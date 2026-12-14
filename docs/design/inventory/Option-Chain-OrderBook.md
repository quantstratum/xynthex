# Option-Chain-OrderBook

Inventory at `origin/main` SHA `74e93ec` (`chore(deps): optionstratlib 0.23 and release v0.14.0 (#170)`). All `file:line` references are relative to the repo root at that SHA. About 40k lines of Rust under `src/` (`book.rs` 5867 and `sequencer.rs` 5935 are the two largest files).

## Purpose

Organization and aggregation layer for option chains on top of `orderbook-rs`. It builds a hierarchy of many `orderbook_rs::OrderBook<T>` leaves (one per call or put contract) and adds chain level services: symbol grammar, instrument status state machine, expiry cycles and lifecycle, strike generation, scoped mass cancel, mark price, Greeks via `optionstratlib`, an optional sequencer with journal and replay, and optional NATS publishing (`src/lib.rs:97-138`). It explicitly is not a matching engine: matching, fills, fees and STP are `orderbook-rs` behavior, and options math is delegated to `optionstratlib` (`src/lib.rs:140-144`).

For Xynthex this is the natural home of the 7 to 8 option chains on the single underlying. It has nothing for spot, futures or perpetuals.

## Version and crates.io status

- `Cargo.toml:3`: `version = "0.14.0"`; `Cargo.toml:4`: `edition = "2024"`; `Cargo.toml:7`: `license = "MIT"` (a `LICENSE` file exists at the root).
- crates.io: `max_stable_version` `0.14.0`, `updated_at` `2026-10-19T16:09:13Z`. Pinned SHA and crates.io are in sync.
- Last release notes: `CHANGELOG.md:16-32` (0.14.0, only the `optionstratlib` 0.22 to 0.23 bump; no source or behavior change).
- No `Cargo.lock` is committed (library crate).

## Public API and key types

Every public item is re-exported at the crate root and under `orderbook::` (`src/lib.rs` "Re-export Convention"; `src/orderbook/mod.rs:96-160`).

Hierarchy (`src/orderbook/mod.rs:5-17`):

| Level | Type | Storage |
| --- | --- | --- |
| All underlyings | `UnderlyingOrderBookManager` | `SkipMap<String, Arc<UnderlyingOrderBook>>` (`underlying.rs:1161`) |
| One underlying | `UnderlyingOrderBook` | owns `ExpirationOrderBookManager` |
| Expirations | `ExpirationOrderBookManager` | `SkipMap<ExpirationKey, Arc<ExpirationOrderBook>>` (`expiration.rs:671`) |
| One expiry | `ExpirationOrderBook` wraps `OptionChainOrderBook` | `OptionChainOrderBookManager` uses `SkipMap<ExpirationKey, ...>` (`chain.rs:958`) |
| Strikes | `StrikeOrderBookManager` | `SkipMap<u64, Arc<StrikeOrderBook>>` (`strike.rs:921`) |
| Strike | `StrikeOrderBook` | one call and one put `OptionOrderBook` |
| Contract | `OptionOrderBook` | `Arc<DefaultOrderBook>` from orderbook-rs (`book.rs:320`) |

Entry points: `UnderlyingOrderBookManager::new()` / `new_with_seed(seed)` (`underlying.rs:1199,1223`), `get_or_create(underlying)` (`underlying.rs:1286`), `UnderlyingOrderBook::get_or_create_expiration` (`underlying.rs:712`), `ExpirationOrderBook::get_or_create_strike` (`expiration.rs:600`), `StrikeOrderBook::call()/put()`, and `UnderlyingOrderBookManager::get_by_symbol(symbol)` (`underlying.rs:1459`). All `get_or_create_*` are idempotent and return shared `Arc` handles. Configuration setters cascade down the tree at every level: `set_stp_mode`, `set_fee_schedule`, `set_clock`, `set_trade_id_namespace` (`underlying.rs:427-517`, `chain.rs:221-290`, `strike.rs:1149-1226`), plus `set_specs` / `set_validation` / `set_expiry_cycle_config` / `set_strike_range_config` / `set_index_feed` on `UnderlyingOrderBook` (`underlying.rs:393-704`).

Leaf `OptionOrderBook` (`book.rs:551-2546`): `add_limit_order*` (with TIF, user, `_full` variants returning the `TradeResult`), `add_post_only_order_*`, `add_iceberg_order_*`, `cancel_order`, `replace_order` / `replace_order_full`, `cancel_all` / `cancel_by_side` / `cancel_by_user`, `evict_expired_orders(now_ms)`, order state tracking (`get_order_status`, `get_order_history`, `purge_terminal_states`), status (`status`, `set_status`, `compare_and_set_status`, `halt`, `resume`, `expire`), and market data reads (`best_quote`, `best_bid/ask`, `mid_price`, `spread_bps`, `snapshot(depth)`, `imbalance`, `vwap`, `micro_price`, `market_impact`). `inner()` / `inner_arc()` expose the raw orderbook-rs book (`book.rs:718,724`).

Services:
- Symbols: `utils::SymbolParser` and `ParsedSymbol` (`utils.rs:285-416`), `SymbolIndex` (`symbol_index.rs:130`, `DashMap<String, SymbolRef>`), `InstrumentRegistry` (`instrument_registry.rs:114`, u32 instrument ids with `allocate()` at `:182`).
- Status and specs: `InstrumentStatus` (`instrument_status.rs:57`), `ContractSpecs` with `ExerciseStyle` and `SettlementType` (`contract_specs.rs:18,37,98`), `ValidationConfig` (`validation.rs`).
- Expiry: `ExpiryCycleConfig` / `CycleRule` (`expiry_cycle.rs:42,74`), `ExpiryScheduler::refresh_expirations` (`expiry_scheduler.rs:183`), `ExpiryLifecycleManager::check_expirations` (`expiry_lifecycle.rs:253`), `ExpiryType` Daily/Weekly/Monthly/Quarterly (`strike_range.rs:36-46`).
- Strikes: `StrikeGenerator::generate_strikes(spot, config)` / `refresh_strikes` / `cleanup_empty_strikes` (`strike_generator.rs:122,323,386`); `StrikeRangeConfig` defaults ±5/10/20/30% by expiry type (`strike_range.rs:66-90`).
- Pricing: `GreeksEngine` with `VolSurface` trait and `FlatVolSurface` (`greeks_engine.rs:99,131,220`), `GreeksAggregator` by account and underlying (`greeks_aggregator.rs:283-519`), `MarkPriceCalculator` (weighted index / mid / last trade with dampening, `mark_price.rs:1-40`), `IndexPriceFeed` trait plus `MockPriceFeed` / `StaticPriceFeed` (`index_feed.rs`, `index_price_feed.rs:267,519`).
- Quotes: `Quote` / `QuoteUpdate` (`quote.rs:30,218`): read only top of book types.

Feature flags (`Cargo.toml:47-50`): `default = []`; `nats = [async-nats, bytes, tokio, orderbook-rs/nats]`; `sequencer = [tokio, orderbook-rs/journal]`. Boundary types are re-exported so consumers need no direct `orderbook-rs` / `pricelevel` dependency: `OrderId`, `Side`, `TimeInForce`, `OrderType`, `STPMode`, `FeeSchedule`, `Clock`, `MonotonicClock`, `StubClock`, `TradeResult`, `Hash32`, `Price`, `Quantity`, `TimestampMs`, `Uuid` (`src/orderbook/mod.rs:150-160`).

## Supported instruments and order types

Instruments: European or American labelled vanilla calls and puts only. `ExerciseStyle` and `SettlementType` are metadata on `ContractSpecs` (`contract_specs.rs:15-43,111`); nothing reads them to exercise or settle. No spot, future, perpetual, combo or spread instrument exists.

Symbol grammar (`utils.rs:366-415`): exactly `UNDERLYING-YYYYMMDD-STRIKE-C|P`, split on `-`, so the underlying cannot contain `-`. Strike is a positive integer `u64` (no fractional strikes); `C`/`c`/`P`/`p` accepted. The date segment is converted to `ExpirationDate::DateTime` at the canonical instant `23:59:59 UTC` (`utils.rs:300,319-350`). `ParsedSymbol::to_symbol` round trips, covered by `tests/unit/props_symbol_roundtrip.rs`. NATS subjects reuse the same parts: `{prefix}.trades|book.{underlying}.{expiry}.{strike}.{C|P}` (`nats.rs:6-14,231-405`).

Capacity: every level is an unbounded `SkipMap`, so the number of expiries and strikes per underlying is limited only by memory. The default `ExpiryCycleConfig` lists 2 daily + 4 weekly + 3 monthly + 4 quarterly = 13 expiries (`expiry_cycle.rs:89-110`), with `MAX_CYCLE_COUNT = 512` per rule (`expiry_cycle.rs:146`). Xynthex's 7 to 8 chains fit comfortably. Expirations keyed by `ExpirationKey`, which separates relative `Days` keys from absolute `DateTime` keys and never calls `Utc::now()` (`expiration_key.rs:31-75`).

Order types on the wrapper: limit, post only, iceberg; TIF GTC / IOC / FOK / GTD / DAY (wire tags in `sequencer.rs:238-260`); replace; cancel; mass cancel by scope (contract, strike, chain, expiration, underlying, global) with by side and by user filters (`MassCancelScope`, `MassCancelType`, `sequencer.rs:113,141`). Market orders and the orderbook-rs `special_orders` (stop, pegged and so on, enabled at `Cargo.toml:72`) are not wrapped; they are reachable only through `inner()` and then bypass the status check, price band and sequencer. Self trade prevention via `STPMode` and fees via `FeeSchedule` are passed through to the engine. Price band `[min_price, max_price]` is enforced crate side (`book.rs:1094`).

Instrument status (`instrument_status.rs:57-140`): `Pending`, `Active`, `Halted`, `Settling`, `Expired` with an enforced transition table (`can_transition`); only `Active` accepts orders. New leaves are created `Active` (`book.rs:530`), so listing is implicit on first `get_or_create_*` (or on the first sequenced `AddOrder`, which parses the symbol and creates the book: `sequencer.rs:2213-2232`).

## Matching, clock, event recording and replay

Matching: entirely orderbook-rs (`src/lib.rs:140-144`). The default build is fully synchronous; no `.await` on the order path (`src/lib.rs:145-151`).

Clock and timestamps:
- Engine clock: injectable `Arc<dyn Clock>` installed at leaf construction (`book.rs:426-432`); otherwise the upstream `MonotonicClock`. Cascades via `set_clock` at every level. Two gaps remain. (1) The cascade installs ONE shared `Arc<dyn Clock>` on every leaf; with `StubClock`, which advances on every read, any read on any leaf moves the shared counter, so timestamps depend on the global call order across books. A settable clock (OrderBook-rs.md issue 1) is needed. (2) Every leaf installs `OrderStateTracker::new()` (`book.rs:509-518`; tracking is on by default, `book.rs:197`), which uses its own default `MonotonicClock` (OrderBook-rs `src/orderbook/order_state.rs:379-380`); `set_clock` never reaches it, so order status and history timestamps stay wall clock under an injected clock.
- Trade ID namespace: by default upstream 0.15 derives a UUIDv5 from wall clock nanoseconds, the pid and a counter (OrderBook-rs `src/orderbook/book.rs:113-135`), so it is not deterministic. This repo's own docs still say random `Uuid::new_v4()` (`sequencer.rs:38-39`, `src/lib.rs:162-164`), which is stale; the conclusion (non-deterministic by default) stands, only the cause differs; with `set_trade_id_namespace(root)` each leaf derives `UUIDv5(root, symbol)` (`book.rs:433-445`).
- Wall clock readers outside tests: `utils::nanos_since_epoch` (`utils.rs:61`, used for the sequencer envelope default and for `MockPriceFeed` / `StaticPriceFeed` timestamps, `index_price_feed.rs:318,540`); `GreeksEngine` uses `current_timestamp_ns()` both for its throttle and to stamp `GreeksUpdate.timestamp_ns` delivered to listeners (`greeks_engine.rs:599-613,671`); `calculate_tte_years` uses `Utc::now()` (`greeks_engine.rs:688-689`). `GreeksEngine::calculate_greeks` itself takes `tte_years` explicitly (`greeks_engine.rs:360-368`) and is pure.
- Lifecycle and scheduling take `now: DateTime<Utc>` as a parameter (`expiry_lifecycle.rs:253-259`, `expiry_scheduler.rs:183,290`, `expiry_cycle.rs:228`); GTD/DAY eviction takes `now_ms` (`book.rs:2058`, `underlying.rs:938`). These are clock injectable by design.
- `ExpirationDate::Days` is wall clock relative and not replay stable (`src/lib.rs:152-158`); lifecycle skips `Days` expiries entirely (`expiry_lifecycle.rs:280-285`).
- Subtle mismatch: symbol expiries sit at 23:59:59 UTC (`utils.rs:300`), while the lifecycle moves to `Settling` at `expiry_time_utc` 08:00 and `Expired` at 08:30 of the same date by default (`expiry_cycle.rs:115-129`). TTE computed from the `ExpirationDate` therefore stays positive for ~16h after trading has stopped.

Randomness and ordering: no `rand` dependency. Non test `Uuid::new_v4()` only for internal per node ids (`book.rs:529`, `chain.rs:73`, `expiration.rs:72`, `strike.rs:123`), not used in trade payloads. Hierarchy iteration is over ordered `SkipMap`s, so mass cancel and eviction sweeps are deterministic (`src/lib.rs:117-119`). `DashMap`/`HashMap` appear in `SymbolIndex`, `InstrumentRegistry`, `GreeksAggregator` (`greeks_aggregator.rs:286`) and `StrikeRangeConfig` holders (`strike_range.rs:358`); the registry doc says journal consumers get sorted output (`instrument_registry.rs:242`). Greek sums use `Decimal`, so order does not change results. Listener notification order is a `Vec` (`greeks_engine.rs:225`).

Threads: none spawned on the core path. `MockPriceFeed` runs one background drain thread per subscriber with keep latest coalescing (thread spawned at `index_price_feed.rs:410-412`; coalescing at `:96-110`), which makes it unsuitable as a deterministic feed. NATS publishers spawn tokio tasks (`nats.rs:157-170,415-460`).

Sequencer (`sequencer` feature, `sequencer.rs:1-80`):
- `SequencedUnderlyingOrderBook` owns one sequencer per underlying (`sequencer.rs:947`). `submit` holds a mutex gate across assign, execute and journal append, so journal order equals sequence order equals mutation order (`sequencer.rs:1227-1280`). This is a single writer per underlying; multiple callers are serialized, not rejected.
- Commands (`OptionChainCommand`, `sequencer.rs:236-414`): `AddOrder` (limit / post only / iceberg via `OrderKind`, `sequencer.rs:188-201`), `CancelOrder`, `MassCancel`, `SetInstrumentStatus`, `EvictExpiredOrders { now_ms }`, `ReplaceOrder`. Results: `OrderAdded`, `OrderCancelled`, `MassCancelled`, `StatusChanged`, `Rejected`, `BookNotFound`, `ExpiredEvicted`, `OrderReplaced` (`sequencer.rs:414-525`).
- Event envelope `OptionChainEvent { sequence_num, timestamp_ns, command, result }` (`sequencer.rs:549-562`), serde with `deny_unknown_fields` and pinned casing for wire stability.
- Journal: `OptionChainJournal` trait (`append`, `read_from`, `last_sequence`, `entry_count`, `read_from_with_limit`; `sequencer.rs:584-650`). Only implementation: `InMemoryOptionChainJournal` (`sequencer.rs:651-730`). No file backed journal in this crate.
- Determinism: inject `set_clock`, `set_trade_id_namespace` and `set_timestamp_ns_source` before the first submit, and two identical runs yield byte identical journals (`sequencer.rs:36-75`, `sequencer.rs:1108-1171`).
- Replay: `replay(from_sequence)` re-executes commands and discards journaled results; the oracle compares book state, not trade payloads (`sequencer.rs:2300-2389`). Out of band status changes (direct `halt`, or `ExpiryLifecycleManager` running on its own) are not journaled and are not reproduced (`sequencer.rs:2306-2316`). Mark price is not journaled (`src/lib.rs:159-161`).

## Persistence, transport and performance

- Persistence: none beyond the in memory journal. Types are serde serializable; there is no snapshot or restore API for the hierarchy other than journal replay. `new_with_seed` resumes instrument id allocation after a rebuild (`underlying.rs:1213-1235`).
- Transport: NATS JetStream publishing only, behind `nats` (`nats.rs:1-50`): per contract trade and book change publishers built before the leaf is frozen in `Arc` (`build_option_order_book_with_nats`, `build_underlying_manager_with_nats`), with publish and error counters and async `shutdown()` (`nats.rs:419-460`). Publish only; no inbound order transport. No REST, WebSocket or gRPC (those live in Option-Chain-OrderBook-Backend).
- Performance: the only figure written in the repo is `CHANGELOG.md:610`: "`OptionOrderBook::best_quote` is now an allocation-free bounded top-of-book read (~11.75µs → ~69ns)" (#124). `benches/strike_generator_bench.rs:29` states an acceptance target of "< 1ms" for generating 500 strikes; no measured result is recorded. Criterion benches cover orderbook, strike, chain, expiration, underlying, hierarchy, greeks aggregator and strike generator (`benches/mod.rs`, 8 `criterion_group!`).

## Tests and gate state

- Unit tests inline in `src/`: about 932 `#[test]` (no `#[tokio::test]`).
- Integration tests in `tests/unit/` (single `[[test]]` target, `Cargo.toml:57-59`): about 40 `#[test]`, including 6 `proptest!` suites in `props_*.rs` (best quote, chain stats aggregation, get_or_create idempotence, Greeks aggregation, mass cancel scope, symbol round trip), `sequencer_tests.rs` (13) and `nats_tests.rs` (3) gated by features (`tests/unit/mod.rs:16-23`). Doctests on most public items (not counted).
- Fuzz: not found. Benches: 8 Criterion groups.
- Makefile `pre-push` (`Makefile:63-64`): `fix fmt lint-fix test readme doc`, where `test` is `cargo test --all-features` (`Makefile:21-23`), `lint-fix` is clippy `--all-targets --all-features -D warnings` with `--fix`, and `doc` is `cargo clippy -- -W missing-docs` (`Makefile:66-68`).
- CI workflows (`.github/workflows/`): `build.yml` (ubuntu-22.04 and ubuntu-latest, `make build`), `tests.yml` (`make test`), `lint.yml` (`make lint`), `format_check.yml` (`make fmt-check`), `semver.yml` (`cargo-semver-checks`, all features), `code_coverage.yml` (tarpaulin `--all-features`). Triggers: push on all branches, PRs to `main` and `release/**`.
- CI on main (`gh run list --branch main --limit 5`): all five latest runs green for `74e93ec` on 2026-10-19 (Format Check, Lint, SEMVER, Run Tests, Code Coverage Report). Build was not among the five listed.

## Dependencies on the other repos

Upstream (from `Cargo.toml:70-90` workspace deps; `special_orders` at `Cargo.toml:73`):

| Crate | Requirement | crates.io latest | Local checkout |
| --- | --- | --- | --- |
| orderbook-rs | `0.15`, features `special_orders` (+ `nats`, `journal` via features) | 0.15.0 | OrderBook-rs `Cargo.toml:3` 0.15.0 |
| pricelevel | `0.10` | 0.10.2 | PriceLevel `Cargo.toml:3` 0.10.2 |
| optionstratlib | `0.23`, `default-features = false`, `pricing` | 0.23.0 | OptionStratLib origin/main `ea531437` is 0.23.0 (`Cargo.toml:227`) |
| async-nats | `0.50` (must match orderbook-rs, comment at `Cargo.toml:74-78`) | | |

Downstream (reverse deps found in the `Cargo.toml` of the local checkouts):
- Option-Chain-OrderBook-Backend 0.6.0 (origin/main `35f43ea`): `option-chain-orderbook = "0.14"`, `optionstratlib 0.23`, `orderbook-rs 0.15` (`Cargo.toml:75-77`).
- fauxchange 0.4.0 (origin/main `ab0eb51`): `option-chain-orderbook = { version = "0.14", features = ["sequencer"] }` (`Cargo.toml:45`), `optionstratlib 0.23` (`Cargo.toml:85`).
- market-maker-rs 0.6.0 (origin/main `5213456`): optional `option-chain-orderbook = "0.14"` (`Cargo.toml:47`), optional `optionstratlib 0.23` (`Cargo.toml:45`), `orderbook-rs 0.15` (`Cargo.toml:39`).
- OptionChain-Simulator 0.4.0 (origin/main `fe8f934`): no dependency on this crate (only `optionstratlib 0.23`).
- tessera-rl: no dependency found (no local checkout).

All consumers on origin/main are aligned on 0.14 and `optionstratlib 0.23`, so a Xynthex build can take them together without duplicate `optionstratlib` types. Mixing in an older 0.13 consumer would pull two `optionstratlib` versions with incompatible `Greek` types (`CHANGELOG.md:20-28`).

## What Xynthex could reuse as is

- The whole option side: one `UnderlyingOrderBook` holding 7 to 8 `ExpirationOrderBook`s with call/put books per strike, `get_by_symbol` routing, and the `SymbolParser` grammar for option symbols.
- `SequencedUnderlyingOrderBook` as the option venue's command path, with `StubClock` (re-exported), a fixed trade ID namespace and an injected `timestamp_ns` source: byte identical journals across runs are a documented guarantee (`sequencer.rs:36-75`), subject to the shared clock and order state tracker caveats above.
- `InstrumentStatus` state machine and `SetInstrumentStatus` command for halts and resumes.
- `ExpiryCycleConfig::generate_dates(from)`, `ExpiryScheduler`, `StrikeGenerator` and `ExpiryLifecycleManager::check_expirations(now, ...)` driven from the Xynthex clock (all take `now` as input).
- `GreeksEngine::calculate_greeks` (pure, explicit TTE), `VolSurface` trait, `GreeksAggregator` for book level risk of market maker and hedger agents.
- `MarkPriceCalculator` for option marks; `StaticPriceFeed` value type or a custom `IndexPriceFeed` impl.
- Leaf market data reads (`snapshot`, `best_quote`, `micro_price`, `vwap`, `imbalance`) for agent observations and the web frontend.
- NATS subject layout as a reference for event fan out, if Xynthex uses NATS.

## Gaps for Xynthex

| Topic | State | Evidence |
| --- | --- | --- |
| Spot book | absent | Only `OptionOrderBook` leaves; the hierarchy ends at call/put (`mod.rs:5-17`). Xynthex would use orderbook-rs directly. |
| Dated futures | absent | No futures type, symbol form or book; `SymbolParser` requires `-C`/`-P` (`utils.rs:366-415`). |
| Perpetual swap | absent | Not found. |
| Funding | absent | Not found (no funding rate, interval or payment code). |
| Expiry lifecycle | partial | Status machine and Active to Settling to Expired to Removed with order cancellation exist (`expiry_lifecycle.rs:1-14,253-400`), driven by injected `now`. Missing: settlement price capture, intrinsic payoff, exercise or assignment, cash flows to accounts. `ExerciseStyle`/`SettlementType` are inert metadata (`contract_specs.rs:15-43`). Lifecycle transitions are not journaled (`sequencer.rs:2306-2316`). |
| Multi book | partial | Many option books per underlying in ordered maps: yes. One sequencer per underlying covers only option books (`sequencer.rs:9-14`); no shared sequence across spot, futures, perp and options, so a cross venue global order needs a layer above. |
| Accounts | absent | Orders carry an opaque `user_id: Hash32` (`book.rs:1222`, `cancel_by_user`). No balances, positions from fills or PnL. `GreeksAggregator` positions are pushed manually by the caller (`greeks_aggregator.rs:309`); fills never update them. |
| Margin | absent | Not found. `MarkPriceCalculator` docs mention margin and liquidation as uses (`mark_price.rs:9-12`) but no margin or liquidation code exists. |
| Deterministic clock | partial | Engine clock, trade id namespace and envelope timestamp injectable (`book.rs:426-445`, `sequencer.rs:1108-1171`); lifecycle and eviction take `now`. Remaining wall clock reads: per-leaf `OrderStateTracker` (`book.rs:509-518`, not reached by `set_clock`), `GreeksEngine` throttle and `GreeksUpdate.timestamp_ns` (`greeks_engine.rs:599-613`), `calculate_tte_years` (`greeks_engine.rs:688`), feed timestamps (`index_price_feed.rs:318,540`), and the `Days` expiry variant (`src/lib.rs:152-158`). `MockPriceFeed` uses a background thread with coalescing (`index_price_feed.rs:96-110`). The shared clock installed by `set_clock` makes `StubClock` timestamps depend on cross-book call order; a settable clock is needed. Defaults are wall clock. |
| Market maker / quoting helpers | partial | Read side only: `Quote`, `QuoteUpdate`, `atm_strike(spot)` (`chain.rs:705`), `StrikeGenerator`. No mass quote, quote replace pair or quote engine in this crate (market-maker-rs depends on it for that). |
| Market and special orders | partial | Not wrapped and not journaled; only via `inner()` (`book.rs:718`), which bypasses status checks and the sequencer. `OrderKind` is `Limit`, `PostOnly`, `Iceberg` only (`sequencer.rs:188-201`). |
| Durable journal / snapshots | absent | Only `InMemoryOptionChainJournal` (`sequencer.rs:651`). No hierarchy snapshot. |
| Fractional strikes | absent | Strike is `u64` integer in symbols and maps (`strike.rs:921`). Fine if Xynthex prices in ticks. |
| Expiry instant consistency | partial | Symbol expiry 23:59:59 UTC vs lifecycle 08:00/08:30 UTC default (`utils.rs:300`, `expiry_cycle.rs:115-129`). |
| Version alignment | present | All consumers on origin/main use 0.14 and `optionstratlib 0.23` (see dependencies section). |

## Suggested upstream issues

1. **Clock injected Greeks time and order state tracker**: `GreeksEngine` throttle, `GreeksUpdate.timestamp_ns` and `calculate_tte_years` read `SystemTime::now` / `Utc::now`, and the per-leaf `OrderStateTracker` keeps its default `MonotonicClock` (`book.rs:509-518`). Add `calculate_tte_years_at(expiration, now)`, route the Greeks timestamps through the crate `Clock`, and build the tracker with `OrderStateTracker::with_clock` using the leaf clock. Also accept a settable clock (OrderBook-rs.md issue 1) so a shared clock does not make timestamps depend on cross-book call order. Scope: `greeks_engine.rs`, `book.rs`, tests.
2. **Deterministic price feed**: a synchronous `IndexPriceFeed` impl with caller supplied timestamps and inline delivery (no drain thread, no coalescing), for simulation. Scope: new type in `index_price_feed.rs`.
3. **Journal lifecycle transitions**: let `ExpiryLifecycleManager` run through the sequencer (new `LifecycleTick { now_ms }` command or emit `SetInstrumentStatus` commands) so replay reproduces Settling and Expired. Scope: sequencer command plus lifecycle refactor, wire format addition.
4. **Settlement and exercise hook**: on Settling or Expired, compute a settlement price from the index (with a configurable averaging window), produce per contract intrinsic values and emit `SettlementEvent`s; honor `SettlementType` and `ExerciseStyle`. Accounts stay outside the crate; the event is the contract. Scope: medium; new module plus listener.
5. **Unify expiry instant**: make symbol parsing and lifecycle share one expiry time of day (take `ExpiryCycleConfig::expiry_time_utc` or document the 23:59:59 convention for TTE). Scope: small, but a behavior change.
6. **Sequenced market and IOC sweep orders**: add `OrderKind::Market` (and optionally stop orders from `special_orders`) to the journaled path so agents never need `inner()`. Scope: sequencer and leaf wrapper.
7. **Fill to position bridge**: optional listener that updates `GreeksAggregator` positions from `TradeResult`s keyed by `user_id`, so risk aggregation follows fills automatically. Scope: small to medium.
8. **Durable journal and snapshot**: a file or append log `OptionChainJournal` implementation (or reuse of the orderbook-rs journal) plus a hierarchy snapshot to bound replay time. Scope: medium.
9. **Shared external sequencer**: allow a `SequencedUnderlyingOrderBook` to accept an externally assigned sequence number and timestamp, so one Xynthex sequencer can order spot, futures, perp and option commands on a single clock. Scope: API addition in `sequencer.rs`.
10. **Generalize the symbol grammar or expose a parser trait**: optional futures form (`UNDERLYING-YYYYMMDD-F`) and perp form (`UNDERLYING-PERP`) or a pluggable parser, so one symbol namespace covers all Xynthex instruments. Scope: small if kept parse only.
