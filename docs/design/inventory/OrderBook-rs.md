# OrderBook-rs

Pinned at `origin/main` SHA `54df8eb` (merge of PR #307). All `file:line` references are relative to the repo root at that SHA unless another repo is named.

## Purpose

Single-symbol limit order book and matching engine (crate `orderbook-rs`, lib `orderbook_rs`). One `OrderBook<T>` holds the bids and asks of one symbol, matches with price-time priority through `pricelevel::PriceLevel`, and adds STP, fees, tick/lot/size rules, risk limits, kill switch, mass cancel, snapshots, an event journal with deterministic replay, NATS publishers and a binary wire codec. It is the matching core under Option-Chain-OrderBook, fauxchange and market-maker-rs. The crate docs describe it as lock-free and concurrent (`src/lib.rs:1-31`); trades, `TradeResult` and level queues are exact under any concurrency, and only the execution statistics need a single submitting thread to be exact (`src/orderbook/book.rs:225-229,243-246`). The single-writer design is the sequencer's: "single-threaded Sequencer (LMAX Disruptor pattern)" (`src/orderbook/sequencer/mod.rs:3-4`).

## Version and crates.io status

- `Cargo.toml` version: `0.15.0` (`Cargo.toml:3`); edition `2024` (`Cargo.toml:4`); license `MIT` (`Cargo.toml:7`).
- crates.io: `max_stable_version` = `"0.15.0"`, `updated_at` = `"2026-09-30T11:43:53Z"`. The pinned SHA is **not** the published version: `54df8eb` is 4 commits after the published source commit `2aca8c9` (crates.io `.cargo_vcs_info.json` of 0.15.0; tag `v0.15.0` resolves to it, `633b5e9` being the annotated tag object) and changes `src/` in 8 files, mostly the `fetch_update` to `try_update` migration. Main is ahead of 0.15.0, and the `try_update` note below applies to unreleased main only.
- MSRV: no `rust-version` key in `Cargo.toml` (not found). `rust-toolchain.toml` pins `channel = "stable"`. Edition 2024 implies Rust 1.85 or later; main (not 0.15.0) uses `AtomicU64::try_update` (`src/orderbook/clock.rs:142`, `src/orderbook/book.rs:839`), which needs a recent stable toolchain.
- Dependency on PriceLevel: `pricelevel = "0.10.2"` (`Cargo.toml:234`).

## Public API and key types

Modules (`src/orderbook/mod.rs:7-89`): `book`, `clock`, `error`, `implied_volatility`, `iterators`, `manager`, `market_impact`, `matching`, `statistics`, `stp`, `book_change_event`, `modifications`, `operations`, `snapshot`, `trade`, `fees`, `mass_cancel`, `metrics`, `order_state`, `reject_reason`, `risk`, `serialization`, `nats` / `nats_book_change` (feature `nats`), `repricing` / `stop_orders` (feature `special_orders`), `stop_protection`, `sequencer`. Top level also has `utils` and `wire` (`src/lib.rs:1723-1747`) and a `prelude` (`src/prelude.rs:20-93`).

Key types and entry points:
- `OrderBook<T>` (`src/orderbook/book.rs`): constructors `new` (1111), `with_clock` (1125), `with_clock_and_namespace` (1212), `with_tick_size` (2124), `with_lot_size` (2159), `with_trade_listener` (2166), `with_trade_and_price_level_listener` (2239), `with_stp_mode` (2702). Setters `set_clock` (1223), `set_trade_id_namespace` (1245), `set_fee_schedule` (2351), `set_tick_size` (2454), `set_lot_size` (2522), `set_min_order_size` (2562), `set_max_order_size` (2573), `set_stp_mode` (2603), `set_market_close_timestamp` (2720), `set_risk_config` (1486), `engage_kill_switch` / `release_kill_switch` (1408 / 1414). Queries `best_bid` (2739), `mid_price` (2789), `last_trade_price` (2800).
- Order entry: `add_order` / `add_order_with_result` (`src/orderbook/modifications.rs:2416`, `2501`), `cancel_order` (1242), `update_order` (778); helpers in `src/orderbook/operations.rs:25-526` (`add_limit_order*`, `add_iceberg_order*`, `add_post_only_order*`, `submit_market_order*`, `submit_market_order_by_amount*`).
- Mass cancel and expiry: `cancel_all_orders`, `cancel_orders_by_side`, `cancel_orders_by_user`, `cancel_orders_by_price_range`, `evict_expired_orders` (`src/orderbook/mass_cancel.rs:497`, `678`, `777`, `878`, `1040`).
- Results and events: `TradeResult` (`src/orderbook/trade.rs:15`, carries `match_result`, `total_maker_fees`, `total_taker_fees`, `engine_seq`, `quote_notional`), `TradeEvent` (`trade.rs:355`), `PriceLevelChangedEvent` (`src/orderbook/book_change_event.rs:21`), `OrderStateTracker` / `OrderStatus` (`src/orderbook/order_state.rs:314`, `112`), `RejectReason` (`src/orderbook/reject_reason.rs:73`), `OrderBookError` (`src/orderbook/error.rs:9`).
- Snapshots: `OrderBookSnapshot` (`src/orderbook/snapshot.rs:27`), `OrderBookSnapshotPackage` (`snapshot.rs:330`, format version 6 at `snapshot.rs:266`), `EnrichedSnapshot` (`snapshot.rs:666`).
- Multi-book: `BookManager<T>` trait (`src/orderbook/manager.rs:288`), `BookManagerStd` (347), `BookManagerTokio` (757).
- Clock: `Clock` trait, `MonotonicClock`, `StubClock` (`src/orderbook/clock.rs:31`, `52`, `75`).
- Sequencer: see section 5.
- Serialization: `EventSerializer` trait (`src/orderbook/serialization.rs:80`), `JsonEventSerializer`, `BincodeEventSerializer` (feature `bincode`).
- Type aliases: `DefaultOrderBook = OrderBook<()>` (`src/lib.rs:1808`), `OrderId = Id` (`src/lib.rs:1814`).

Feature flags (`Cargo.toml:113-121`): `special_orders` (pegged orders, off-book trailing stops), `nats` (async-nats, bytes), `bincode`, `journal` (crc32fast, memmap2), `alloc-counters`, `metrics`, `wire` (zerocopy). Default is empty. `tokio` is a mandatory dependency (`Cargo.toml:96`), used only by `BookManagerTokio` and the NATS publishers (`doc/architecture.md:144-145`).

## Supported instruments and order types

- Order types come from `pricelevel::OrderType<T>` (pricelevel 0.10.2 `src/orders/order_type.rs:144`): `Standard`, `IcebergOrder`, `PostOnly`, `TrailingStop`, `PeggedOrder`, `MarketToLimit`, `ReserveOrder`. Market orders by quantity and by quote notional are separate entry points (`operations.rs:378`, `472`). Trailing stops are held off book and elected on last trade (`special_orders`, `src/orderbook/mod.rs:76-82`); elected stops can be bounded by a protection collar `StopProtection` (`src/orderbook/stop_protection.rs:73`, `src/lib.rs:41-64`). Pegged repricing is caller-driven via `RepricingOperations::reprice_pegged_orders` / `reprice_special_orders` (`src/orderbook/repricing.rs:359-361`).
- Time in force (pricelevel `src/orders/time_in_force.rs:14-45`): `Gtc`, `Ioc`, `Fok`, `Gtd(u64 ms)`, `Day` (against `set_market_close_timestamp`, `book.rs:2720`).
- STP: `STPMode::{None, CancelTaker, CancelMaker, CancelBoth}` (`src/orderbook/stp.rs:139-178`). Enabling STP serializes takers on that book (`book.rs:448-461`).
- Fees: `FeeSchedule { maker_fee_bps: i32, taker_fee_bps: i32 }` with maker rebates (`src/orderbook/fees.rs:77-87`, `409`). Fees are per book, not per account or tier.
- Tick, lot, min and max size: per book (`book.rs:2454-2573`).
- Risk: `RiskConfig` with per-account max open orders, per-account max notional, price band in bps against a `ReferencePriceSource` (`src/orderbook/risk.rs:123-136`). "Account" here is the `user_id: Hash32` on the order; there is no balance or position.
- Instrument notion: only `symbol: String` on the book and in snapshots (`snapshot.rs:29`). No instrument semantics in this crate: no instrument type, contract size, expiry or settlement price field. The words "multiplier" (`book.rs:39`, a basis point constant) and "settlement" (`risk.rs:238`, reservation settlement) appear with unrelated meanings; `contract_size`, `funding`, `perpetual` and `margin` were not found in `src/` outside tests. Prices are `u128` and quantities `u64` integer units; scaling is the caller's job.
- `implied_volatility` module: Black-Scholes IV from book prices (`src/orderbook/implied_volatility/mod.rs:1-15`), a read-side helper, not an option instrument.

## Matching, clock, event recording and replay

### Matching
`match_order` path lives in `src/orderbook/matching.rs`. The taker timestamp is read once per submit from the book clock: `let taker_ts = self.clock().now_millis();` (`matching.rs:1043`) and passed to `PriceLevel::match_order`, which since pricelevel 0.8 no longer reads the wall clock (pricelevel 0.10.2 `src/lib.rs:462-482`). Levels are `crossbeam_skiplist::SkipMap<u128, Arc<PriceLevel>>` (`book.rs:289`, `295`); order index and user index are `DashMap` (`book.rs:301`, `306`). Entry points take a `std::sync::RwLock<()>` submit gate (`book.rs:468`): fill-or-kill, mass cancel, eviction, STP books and pending-stop books take the write side; ordinary adds take the read side and run concurrently (`book.rs:436-466`).

### Clock and time sources
- `Clock` trait (`clock.rs:31-40`), stored as `Arc<dyn Clock>` on the book (`book.rs:678`). Default is `MonotonicClock`, which is wall clock: `crate::utils::current_time_millis()` (`clock.rs:54-58`) over `SystemTime::now()` (`src/utils/time.rs:68`, `125`). `StubClock` is a counter that advances by `step` on every call (`clock.rs:75-160`). Implementers can write their own `Clock` (tests do: `src/orderbook/tests/listener_emission.rs:955`).
- Book reads of the injected clock: taker match time (`matching.rs:1043`), `has_expired` at admission (`src/orderbook/private.rs:57-60`), snapshot timestamp (`book.rs:5176`), enriched snapshot (`book.rs:6167`), order state history (`order_state.rs:565`, `730`; tracker defaults to `MonotonicClock`, `order_state.rs:378-380`).
- Wall clock outside the injected clock: `TradeEvent.timestamp` in the managers (`manager.rs:197`, documented as observability only, not journaled); NATS book change batches (`src/orderbook/nats_book_change.rs:831`) and the retry jitter seed in NATS common (`src/orderbook/nats_common.rs:623`, not a published timestamp); default trade-id namespace mixes `SystemTime::now()` nanos and pid (`book.rs:113-136`).
- Order `timestamp` fields are caller-supplied inside `OrderType`; queue priority is insertion order in the level.
- Hazard: `StubClock` advances on every read, so taking a snapshot or an order state transition changes later timestamps. Determinism holds only if the full call sequence (including observers) is identical. There is no settable "simulation time" clock in the crate.

### Randomness and ordering
- No RNG in production code. Every `Uuid::new_v4()` in `src/` sits inside `#[cfg(test)]` modules (checked per file, e.g. `trade.rs:481/488`, `mass_cancel.rs:1343/1350`).
- Trade ids: `UuidGenerator` over a namespace (`book.rs:309`, `1135`). Default namespace is unique per construction (wall clock + pid + counter, `book.rs:113-136`); deterministic when set with `set_trade_id_namespace` / `with_clock_and_namespace` (`book.rs:1212`, `1245`). Stop child ids derive from the namespace (`src/orderbook/stop_orders.rs:189`).
- Per-book ordering is deterministic by contract: mass cancel and eviction walk `SkipMap` key order (bids ascending, then asks) and avoid the non-deterministic `iter_orders` view (`mass_cancel.rs:466`, `905-908`, `1058-1062`).
- `HashMap` iteration order leaks in the managers: `books: HashMap<String, OrderBook<T>>` (`manager.rs:352`, `762`); `cancel_all_across_books`, `cancel_by_user_across_books`, `cancel_by_side_across_books`, `evict_expired_across_books` iterate it (`manager.rs:578-656`), and `symbols()` returns keys unordered (`manager.rs:700`). Results are keyed maps, but listener side effects across books happen in random order.
- Listener delivery: after commit, in `engine_seq` order per book, on the dispatching thread (`book.rs:253-262`). With one submitting thread this is synchronous and ordered.
- `engine_seq` is per book (`AtomicU64`, `book.rs:311-316`, `next_engine_seq` at `book.rs:837`). Replay into a fresh book yields fresh seqs (`book.rs:314-315`). No global sequence across books.

### Event recording (sequencer and journal)
Location: `src/orderbook/sequencer/` (`mod.rs:1-54`). Types are always compiled; only `FileJournal` needs `journal`.
- `SequencerCommand<T>` (`types.rs:35`): `AddOrder`, `CancelOrder`, `UpdateOrder`, `MarketOrder`, `MarketOrderByAmount`, `CancelAll`, `CancelBySide`, `CancelByUser`, `CancelByPriceRange`, `EvictExpiredOrders { now_ms }` (`types.rs:35-130`). `#[non_exhaustive]`, append-only bincode indices.
- `SequencerResult` (`types.rs:148`), including `RejectedWithCode { code, may_have_mutated, stp_mode }` and `MatchAborted`; `CommittedTrade` / `CommittedPrefix` (`types.rs:295`, `types.rs:310`).
- `SequencerEvent<T> { sequence_num, timestamp_ns, command, result }` (`types.rs:577-591`). `timestamp_ns` is documented as wall clock (`types.rs:583-585`). No symbol or book id field.
- `Journal<T>` trait: `append`, `read_from`, `last_sequence`, `verify_integrity` (`journal.rs:63-119`); strictly increasing sequence enforced on append (`journal.rs:73-77`).
- `InMemoryJournal<T>` (`in_memory_journal.rs:82`).
- `FileJournal<T>` (feature `journal`, `file_journal.rs:938`): `open` (969), `open_with_segment_size` (983), `archive_segments_before` (1060). Entry format `[len u32][seq u64][timestamp_ns u64][JSON payload][CRC32]` (`file_journal.rs:7-17`), payload is `serde_json` (`file_journal.rs:1119`), CRC via crc32fast, memmap2 segments of 256 MB default (`file_journal.rs:73`), `msync` per append, torn-tail recovery (`file_journal.rs:33-57`).
- What is missing: there is no `Sequencer` struct or run loop in the crate (`grep "struct Sequencer"`: not found). The caller must execute each command against the book, build the `SequencerEvent` (assign `sequence_num`, `timestamp_ns`, map the result with `SequencerResult::from_submit_failure` or `CommittedPrefix::try_from_match_result`), and `append` it. The docs say "Use journal.append(&event) in the Sequencer run loop" (`file_journal.rs:934`). Option-Chain-OrderBook ships such a wrapper (`SequencedUnderlyingOrderBook`, `OptionChainEvent` with an injectable `set_timestamp_ns_source`, in `Option-Chain-OrderBook/src/orderbook/sequencer.rs:549`, `736-792`).

### Replay
- `ReplayEngine<T>` (stateless, `replay.rs:565`; requires `T: Default`, `replay.rs:570`): `replay_from` (764), `replay_from_with_progress` (794), `replay_from_with_config` (836), `replay_from_with_clock` (885), `replay_from_with_clock_and_progress` (916), `replay_from_with_clock_and_config` (961), `verify(journal, expected_snapshot)` (1143). Equality oracle `snapshots_match` (1851). Errors `ReplayError` (273), `MassCancelDivergence` (477).
- `ReplayBookConfig` (`replay.rs:80-156`): fee schedule, STP mode, tick, lot, min, max, trade-id namespace, stop protection. Config is supplied by the caller, not journaled (`replay.rs:61-63`, `doc/architecture.md:119-129`). Byte-identical trade ids need full replay with namespace (`replay.rs:66-75`).
- Replay always targets a fresh book (`replay.rs:802`); the private `apply_event` (`replay.rs:1204`) is not public, so replaying a journal suffix onto a restored snapshot is not supported. `timestamp_ns` is not used by replay.
- Not covered by replay config or journal: market close timestamp (affects `Day` admission via `has_expired`), `RiskConfig` and kill switch (their rejections are skipped, `replay.rs` doc on `replay_from`), config changes mid-run, pegged repricing calls. Concurrent same-id submits are not replayable (`replay.rs:8-24`).

### Snapshot and restore
`create_snapshot` (`book.rs:5139`), `create_snapshot_package` (5207), `restore_from_snapshot_package` (5276), `restore_from_snapshot_json` (5397), `restore_from_snapshot` (5454). Package is JSON with a SHA-256 checksum (`sha2`), fees, STP, stop protection, market close (`snapshot.rs:330-414`).

### Single-threaded deterministic mode
No explicit mode flag. Determinism is obtained by: one submitting thread, `with_clock_and_namespace(symbol, StubClock or custom Clock, fixed Uuid)`, no NATS, and not using the managers' cross-book helpers. Under that setup the book core has no wall clock reads in matching, admission or snapshots.

## Persistence, transport and performance

- Persistence: `FileJournal` (mmap, CRC32, JSON payload) and snapshot packages (JSON plus checksum). No database.
- Transport: NATS JetStream publishers for trades and book changes (`NatsTradePublisher`, `src/orderbook/nats.rs:165`; `NatsBookChangePublisher`), feature `nats`. Binary wire codec only (no server): frames `[len u32][kind u8][payload]`, inbound `NewOrder`, `CancelOrder`, `CancelReplace`, `MassCancel`, outbound `ExecReport`, `TradePrint`, `BookUpdate` (`src/wire/mod.rs:1-30`). REST, WS, gRPC: not found.
- Benchmarks: criterion suite (`benches/mod.rs`) and HDR latency benches (`Cargo.toml:121-185`), plus `benches/compare` adapter. Recorded numbers in `doc/bench/0.14.0/compare-summary.md` (0.13.1 baseline vs 0.14.0 candidate, p50 in ns, median of 5 rounds): `add_only` 667 ns, `mixed_70_20_10` 542 ns, `cancel_only` 848 ns (NOISY), `thin_book_sweep` 300 ns (NOISY), `stp_cancel_maker` 1125 ns, `contended_add_4t` 1377 ns, `snapshot_create_10k` 198655 ns, `snapshot_restore_10k` 3942399 ns, `replay_10k` 4202495 ns (`compare-summary.md:7-18`). Summary counts: FASTER 6, NOISY 3, OK 4, REGRESSION 1 (`contended_add_listeners_8t`, +16.5 %) (`compare-summary.md:13`, `22`). Hardware in `doc/bench/0.14.0/system-info.md`.

## Tests and gate state

- `#[test]` plus `#[tokio::test]`: about 2029 (1351 in `src/`, 678 in `tests/`); 31 are `#[tokio::test]`.
- Property tests (proptest): 12 files, including `tests/unit/replay_determinism.rs`, `tests/unit/clock_determinism_tests.rs`, `tests/unit/engine_seq_monotonic_tests.rs`, and the wire codecs under `src/wire/`.
- Determinism and replay focused tests: `tests/unit/replay_determinism.rs`, `replay_config_tests.rs`, `replay_coverage_tests.rs`, `mass_cancel_determinism_tests.rs`, `repricing_determinism_tests.rs`, `restore_user_orders_determinism_tests.rs`, `filejournal_edge_case_tests.rs`, plus compat fixtures `src/orderbook/tests/fixtures/journal_0_13_1/`.
- Fuzz: not found (no `fuzz/`). Allocation budget test `tests/alloc_budget.rs` (feature `alloc-counters`).
- Makefile `pre-push: fix lint-fix fmt lint-panic test readme doc` (`Makefile:100`); `test` is `LOGLEVEL=WARN cargo test` (default features, `Makefile:22-23`); `lint` is `cargo clippy --all-targets --all-features -- -D warnings` plus `scripts/check_panic_policy.py` (`Makefile:48-60`). Strict production panic policy in `[lints.clippy]` (`Cargo.toml:76-92`).
- CI workflows (`.github/workflows/`): `build.yml`, `tests.yml` (`make test` plus `alloc_budget`), `lint.yml`, `format_check.yml`, `code_coverage.yml` (tarpaulin, `--all-features`), `semver.yml`. The tests job runs default features only, so `journal`, `nats`, `bincode` tests run only under coverage.
- CI on `main` (push of `54df8eb`, 2026-10-05): Run Tests, Lint, Build, Code Coverage Report, Format Check, SEMVER all `success`. `gh run list --branch main --limit 5` shows only Dependabot runs: `cargo` updates failed on 2026-10-13, 2026-10-19, 2026-10-26; `github_actions` updates succeeded. Cause of the cargo Dependabot failures not investigated.

## Dependencies on the other repos

- OrderBook-rs depends on PriceLevel (`pricelevel = "0.10.2"`, `Cargo.toml:234`). PriceLevel does not depend on OrderBook-rs (`PriceLevel/Cargo.toml` of the local checkout).
- Option-Chain-OrderBook 0.14.0 (origin/main `74e93ec`): `orderbook-rs = { version = "0.15", features = ["special_orders"] }`, feature `sequencer = ["dep:tokio", "orderbook-rs/journal"]`, `nats` forwards `orderbook-rs/nats` (`Option-Chain-OrderBook/Cargo.toml:49-50`, `73`).
- Option-Chain-OrderBook-Backend 0.6.0 (origin/main `35f43ea`): `orderbook-rs = { version = "0.15", features = ["special_orders"] }` (`Cargo.toml:77`).
- fauxchange 0.4.0 (origin/main `ab0eb51`): indirect, through `option-chain-orderbook 0.14` with `sequencer` (`fauxchange/Cargo.toml:45`); no direct `orderbook-rs` line.
- market-maker-rs 0.6.0 (origin/main `5213456`): `orderbook-rs = "0.15"` (`market-maker-rs/Cargo.toml:39`); optional `option-chain-orderbook 0.14`.
- OptionStratLib 0.23, OptionChain-Simulator 0.4.0 (origin/main): no dependency on orderbook-rs (not found in their `Cargo.toml`). OrderBook-rs does not depend on OptionStratLib.
- tessera-rl: no local checkout found (not checked).

## What Xynthex could reuse as is

- One `OrderBook<T>` per instrument for the spot book, each dated future, the perpetual, and each option series (option strikes are many books; OCOB already does this). `T` can carry Xynthex order metadata (agent id, strategy tag) on books Xynthex builds itself; it does not hold for option books built by Option-Chain-OrderBook, whose leaf is `Arc<DefaultOrderBook>` = `OrderBook<()>` (Option-Chain-OrderBook `src/orderbook/book.rs:320`).
- Matching core, order types, TIF (`Gtd`, `Day`), STP, fees, tick/lot/size, per-user risk limits, kill switch, mass cancel by user (useful for agent liquidation).
- Determinism building blocks: injectable `Clock`, fixed trade-id namespace, deterministic mass cancel and eviction order, `EvictExpiredOrders { now_ms }` command with journaled time.
- `SequencerCommand` / `SequencerResult` / `SequencerEvent`, `Journal` trait, `InMemoryJournal`, `FileJournal`, `ReplayEngine`, `snapshots_match` as the per-book record and verify layer.
- Snapshot packages for checkpoints; `TradeResult` and `PriceLevelChangedEvent` listeners for feeding a market data bus; `EnrichedSnapshot` and depth statistics for agent observations.
- Wire codec types as a template for the frontend gateway protocol (no transport included).

## Gaps for Xynthex

- Futures (dated): absent. No instrument semantics in the crate (no contract size, expiry or settlement price). A future can trade on a plain book; all contract semantics live outside.
- Perpetual swap: absent. Same as futures: a book can host it, no perpetual concept.
- Funding: absent (grep `funding` in `src/`: only an unrelated comment at `matching.rs:637`). No mark price, index price or funding payment.
- Expiry lifecycle: partial. Order level expiry exists (`Gtd`, `Day`, `evict_expired_orders`, `mass_cancel.rs:1040`). Instrument level expiry (halt, final settlement, book close, delisting) is absent here; Option-Chain-OrderBook has `expiry_lifecycle.rs`, `expiry_scheduler.rs`, `instrument_status.rs` for options only.
- Multi-book: partial. `BookManagerStd` / `BookManagerTokio` hold books by symbol (`manager.rs:347`, `757`), but with `HashMap` iteration order (`manager.rs:578-656`, `700`), per-book `engine_seq` only, and a trade processor on a separate thread or task (`manager.rs:398`, `807`). No cross-book atomic operation, no global sequence.
- Accounts: partial. `user_id: Hash32` per order, user index, per-user risk counters (`risk.rs:123-136`), cancel by user. No balances, positions, PnL, or fee accrual per account (fees are returned in `TradeResult` totals only).
- Margin: absent. Risk limits are order count and resting notional, not collateral or margin.
- Deterministic clock: partial. Injectable `Clock` covers matching, admission, snapshots, order state; replay with clock injection exists. Gaps: `StubClock` advances per read rather than following an external simulation time; `MonotonicClock` is the default everywhere including `OrderStateTracker`; `SequencerEvent.timestamp_ns` is caller-supplied wall clock by docs; manager `TradeEvent.timestamp` and NATS timestamps are wall clock; default trade-id namespace uses wall clock and pid.
- Event recording: partial. Journal and replay exist per book; there is no sequencer run loop, no book id or symbol in `SequencerEvent`, no global multi-book sequence, config changes (fees, risk, market close, kill switch, repricing) are not journaled, and replay cannot start from a snapshot plus suffix.
- Deterministic single-threaded mode: partial. Achievable by discipline (single submitter, injected clock and namespace), not enforced. The core still pays for `RwLock`, `SkipMap`, `DashMap` and atomics.
- Mark price, index price, reference price feeds: partial. `ReferencePriceSource` for risk bands only (`risk.rs:136`).
- Spot settlement (asset transfer on fill): absent.
- Transport for the web frontend: absent (wire codec only; NATS publishers optional).

## Suggested upstream issues

1. **Settable simulation clock.** Motivation: Xynthex drives one deterministic clock across all books; `StubClock` advances per read, so observers perturb time. Scope: add `ManualClock` (`set(ts)`, `advance(d)`, reads do not advance) in `src/orderbook/clock.rs`, and use the book clock for `OrderStateTracker` when created from a book.
2. **Reference sequencer runner.** Motivation: every consumer reimplements command execution plus event building plus append. Scope: a `Sequencer<T, J: Journal<T>>` that owns one book, assigns `sequence_num`, stamps `timestamp_ns` from an injected source, maps results, appends; no threads.
3. **Multi-book sequencing and book id in events.** Motivation: Xynthex replays one run across 15 or more books. Scope: optional `book_id` / symbol on `SequencerEvent` or an envelope type, a global sequence shared across books, a multi-book `ReplayEngine` that rebuilds a set of books from one journal.
4. **Deterministic manager iteration.** Motivation: `HashMap` order in `BookManager*` cross-book helpers and `symbols()`. Scope: switch to `BTreeMap` or `IndexMap` keyed by symbol, document order.
5. **Journal config changes.** Motivation: fees, STP, risk, market close, kill switch and repricing are not journaled, so a run that changes them mid-way cannot be replayed. Scope: new `SequencerCommand` variants (`SetMarketClose`, `SetFeeSchedule`, `SetRiskConfig`, `KillSwitch`, `RepriceSpecialOrders`) appended to the enum.
6. **Replay from snapshot plus suffix.** Motivation: long runs need checkpoints. Scope: public `ReplayEngine::replay_onto(book, journal, from_sequence)` using the existing `apply_event`, with namespace and `engine_seq` restoration rules.
7. **Remove wall clock from the default paths in a deterministic build.** Motivation: `TradeEvent.timestamp` (`manager.rs:197`) and default trade-id namespace (`book.rs:113-136`). Scope: take the book clock for `TradeEvent`, and a `deterministic` constructor or feature that requires an explicit namespace.
8. **Optional single-threaded book.** Motivation: Xynthex runs one thread per simulation; the concurrent structures cost latency and complicate reasoning. Scope: investigate a feature or type parameter that drops the submit gate and atomics; large, may belong in a separate crate.
9. **Instrument metadata hook.** Motivation: futures, perpetual and options need contract size, multiplier, expiry; today only `symbol: String`. Scope: optional `InstrumentSpec` on the book carried in snapshots, without settlement logic (settlement, funding and margin stay in Xynthex or a new crate).
10. **Run journal and nats tests in the CI tests job.** Motivation: `make test` uses default features, so `FileJournal` tests run only under tarpaulin. Scope: add `cargo test --all-features` to `tests.yml`; also look into the failing cargo Dependabot runs on `main`.
