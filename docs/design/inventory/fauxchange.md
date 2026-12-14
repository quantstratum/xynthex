# fauxchange

Pinned checkout: `origin/main` at `ab0eb51` ("fix(deps): build Swagger UI against zip 9", #190). All `file:line` references are relative to the repo root at that SHA unless marked **local doc**. The numbered design docs, PRD and ADRs are gitignored (`.gitignore:3` ignores `/docs`); only `docs/ROADMAP.md` is tracked. Local untracked copies exist in the `docs/` of the local checkout (PRD, 00 to 08, ADR-0001 to 0012) and are cited as **local doc** where used. `docs/ROADMAP.md` at the SHA is stale: it still says v0.0.1 and "no implementation code exists yet" (`docs/ROADMAP.md:15-20`) and every issue checkbox is unticked.

## Purpose

- "Exchange-in-a-box": a local **options** venue simulator for integration testing trading systems, "LocalStack for trading" (`README.md:17-24`). Exposes REST, WebSocket and FIX 4.4.
- It is a venue, not a matching engine: matching, fills, fees and STP live upstream in `orderbook-rs` / `option-chain-orderbook` (`README.md:26-32`).
- Consolidates the Option-Chain-OrderBook-Backend REST/WS surface into one binary (`docs/ROADMAP.md:43-57`; local doc `docs/adr/0001-consolidate-option-chain-orderbook-backend.md`) and absorbs the OptionChain-Simulator model as code (`src/simulation/session.rs:1-31`).
- Product claim is bounded determinism: same journal + config manifest + pinned versions reproduce identical fills, events and resting book per underlying (`README.md:207-230`).
- Explicit non-goals: real settlement or custody, backtester (IronCondor), trader UI (ChainView), reimplemented matching (`docs/ROADMAP.md:308-325`). Options-only universe is a v1.0 constraint (local doc `docs/PRD.md:288-290`); non-option asset classes are a wishlist item, open question Q-8 (`docs/ROADMAP.md:342-343`; local doc `docs/PRD.md:312`).

## Version and crates.io status

| Item | Value | Evidence |
|---|---|---|
| Cargo.toml version | `0.4.0` | `Cargo.toml:3` |
| Edition | 2024 | `Cargo.toml:4` |
| Toolchain | 1.99.0 pinned | `rust-toolchain.toml:15` |
| License | MIT | `Cargo.toml:7`, `LICENSE` |
| crates.io max_stable_version | `0.4.0`, updated_at `2026-10-19T16:41:31Z` | crates.io API query |
| Published versions | 0.0.1, 0.1.0, 0.1.1, 0.2.0, 0.3.0, 0.3.1, 0.4.0 | crates.io API; `CHANGELOG.md:26-142` |
| Docker image | `ghcr.io/joaquinbejar/fauxchange`, targets `runtime-slim` (tags `X.Y.Z`, `latest`) and `runtime-distroless` (`X.Y.Z-distroless`) | `.github/workflows/release.yml:76`; `RELEASE-READINESS.md:399-405` |
| Image status | v0.3.1 release run pushed the image (all four jobs green). v0.4.0 release run failed at `verify` (`cargo-audit=failure` on the tagged SHA), so `publish-crate`, `publish-image`, `github-release` were skipped; crate 0.4.0 was published outside the pipeline. The ghcr package listing could not be read (token lacks `read:packages`). | `gh run view 38049318238`, `gh run view 39287601444` |
| Compose image | builds locally as `fauxchange:local`, optional `postgres:18-alpine` | `docker/docker-compose.yml:52,129` |
| `[patch.crates-io]` | `utoipa-swagger-ui` patched from `patches/` | `Cargo.toml:582-583` |

## Public API and key types

- One crate, library plus one binary (`src/main.rs`, 336 lines; `README.md:153-155`). `#![forbid(unsafe_code)]` (`src/lib.rs:1`). About 75.8k lines in `src/`.
- Public modules: `auth, config, conformance, db, error, exchange, gateway, market_maker, microstructure, models, ohlc, seed, simulation, state, subscription` (`src/lib.rs:231-246`); `error::*` and `models::*` re-exported (`src/lib.rs:252,257`).
- Layering: transport (`gateway`) to application (`state`, `seed`) to domain (`exchange`, `market_maker`, `simulation`, `microstructure`, `ohlc`) plus persistence (`db`) and services (`auth`, `subscription`) (`README.md:157-180`).
- Key types:
  - `AppState` (`src/state.rs:546`): owns the shared `InstrumentRegistry`, a `HashMap<Arc<str>, ActorHandle>` of per-underlying actors (`src/state.rs:549-556`), shared executions/positions/marks stores (`src/state.rs:565-570`), clock, auth, market maker, simulator. Built from `AppStateConfig` (`src/state.rs:356-399`). In-process entry point `AppState::submit(VenueCommand)` (`src/state.rs:1841`).
  - `UnderlyingActor<J, E, F, C>` generic over journal, executor, fan-out and clock (`src/exchange/actor.rs:456`); `ActorHandle::submit` (`src/exchange/actor.rs:1034`); seams `VenueClock` (`:76`), `CommandExecutor` (`:137`), `FanOut` (`:170`).
  - `VenueCommand` (`src/exchange/envelope.rs:728-886`): `AddOrder`, `CancelOrder`, `Replace`, `MassCancel`, `SetInstrumentStatus`, `EvictExpiredOrders`, `MarketMakerControl`, `Clock`, `SimStep`. `VenueEvent` (`src/exchange/envelope.rs:899`), `VenueOutcome`, `Fill`, `MassCancelScope` (`:80`), `MassCancelType` (`:109`).
  - `MatchingExecutor` (`src/exchange/executor.rs:223`), `VenueJournal` trait (`src/exchange/journal.rs:886`), `InMemoryVenueJournal` (`:949`), `PgVenueJournal` (`src/db/journal.rs:80`).
  - `Instrument` (`src/exchange/instrument.rs:41`), `Symbol` (`src/exchange/symbol.rs:96`), money `Cents` / `SignedCents` / `Notional` (`src/exchange/money.rs`).
  - `SimClock` (`src/simulation/clock.rs:198`), `ExpirySchedule` (`src/simulation/expiry.rs:96`), `ScenarioBundle` (`src/simulation/replay.rs:346`), `RunManifest` (`src/simulation/manifest.rs:226`), `SplitMix64` seeded streams (`src/rng.rs:1-20`).
  - `MarketMakerEngine` (`src/market_maker/engine.rs:165`), `PersonaConfig` (`src/market_maker/persona.rs:72`).
- Config: layered TOML file + env + CLI with `deny_unknown_fields`; top-level `Config` sections `server, fix, persistence, clock, expiry_lifecycle, determinism, auth, logging, seed, microstructure, rate_limits` (`src/config.rs:1074-1112`). Seed manifest `seeds/default.toml`.

## Supported instruments and order types

- Instruments: **European/American style option contracts only**. Canonical symbol `UNDERLYING-YYYYMMDD-STRIKE-STYLE`, parsed only through upstream `SymbolParser` (`src/exchange/symbol.rs:3-8`). `Instrument` requires a positive strike and a call/put style (`src/exchange/instrument.rs:41-54`). Hierarchy is upstream `Underlying -> Expiration -> Strike -> OptionOrderBook` (`README.md:122-125`).
- Expiry must be absolute `ExpirationDate::DateTime` at canonical `23:59:59 UTC`; relative `Days` refused (`src/exchange/symbol.rs:10-19`).
- The underlying itself is **not a tradable book**: its price is a reference set by `SimStep` (`src/exchange/envelope.rs:868-881`) and stored in `underlying_prices` (`migrations/20260716120100_underlying_prices.sql:9`). Spot, futures, perpetuals: not found (grep `perp`, `funding`, `margin` in `src/`: 0 hits).
- Order types: `Limit`, `Market` (`src/models.rs:291-296`). TIF: `GTC`, `IOC`, `FOK`, `GTD` on REST (`src/models.rs:306-316`); FIX also maps `Day` (`src/gateway/fix/enums.rs:305-309`). Cancel, non-atomic Replace (`src/exchange/envelope.rs:767-769`), MassCancel by hierarchy scope and type All / BySide / ByUser (`src/exchange/envelope.rs:80-115,806`). STP modes configurable (`src/microstructure/stp.rs:27`). Stop, iceberg, post-only order types: not found on the venue surface.
- Statuses: `Active`, `Halted`, `Settling`, `Expired` (`src/exchange/instrument.rs:50-51`); there is no `Settled` (`src/simulation/expiry.rs:18-20`).

## Matching, clock, event recording and replay

- **Single writer per underlying.** One tokio task per underlying is the sole caller of upstream matching (`src/exchange/actor.rs:6-15`). The module comment's premise that upstream `SequencedUnderlyingOrderBook::submit(&self)` is not a single writer is stale for the pinned `option-chain-orderbook` 0.14: `submit` holds `acquire_gate()` across sequence assignment, execution and journal append (Option-Chain-OrderBook `src/orderbook/sequencer.rs:1216-1233` at `74e93ec`). What upstream still lacks is a write-ahead append: its journal append runs after the book mutation, which fauxchange's own write-ahead journal closes. Turn protocol: write-ahead `VenueCommand` append, receipt, execute and capture `VenueOutcome`, append paired `VenueEvent`, then fan-out (`src/exchange/actor.rs:21-44`). Post-mutation append failure seals the underlying. Mailbox is bounded; a full mailbox returns `RateLimited` (`src/exchange/actor.rs:1034-1040`).
- **No venue-wide total order.** `underlying_sequence` is the only journaled total order, per underlying; cross-underlying interleaving is excluded from the oracle (`src/lib.rs:211-212`; `src/simulation/replay.rs:75-80`; local doc `docs/02-matching-architecture.md:143-168`). Venue-wide inputs (`Clock`, `MarketMakerControl`) are fanned to each actor as separate commands and may partially apply (`src/state.rs:2506-2512`).
- **Ordering among concurrent submitters** is the mailbox arrival race; the seeded latency reorder buffer sits before the sequencer and breaks ties on an arrival counter assigned by that race (`src/microstructure/ingress.rs:14-38`). Live reproducibility is claimed only under a stepped clock and serialized admission.
- **Matching**: upstream unchanged through `MatchingExecutor` (`src/exchange/executor.rs:223`); the market primitive is `orderbook_rs::OrderBook::submit_market_order_with_user` (`src/exchange/executor.rs:21`). Venue ids are minted deterministically from lineage + sequence; the engine's process-local ids and wall-clock trade timestamps are excluded from the oracle (`src/exchange/identity.rs:24-27`). That comment's `Uuid::new_v4` wording is old: OrderBook-rs `54df8eb` mints ids with a `UuidGenerator` over a namespace that defaults to wall clock plus pid (OrderBook-rs `src/orderbook/book.rs:113-135,1135`), so the ids are still non-deterministic by default, for a different reason.
- **Clock: injectable and simulated, not wall clock on the sequenced path.** `VenueClock` trait (`src/exchange/actor.rs:76`); `SimClock` is an atomic read (`src/simulation/clock.rs:269`) with modes `Realtime`, `Accelerated { multiplier }`, `Stepped { step_ms }` (`src/simulation/clock.rs:98-115`). Only the off-path cadence driver reads `SystemTime` (`src/simulation/clock.rs:357,426`); stepped mode spawns no driver (`src/state.rs:3192-3197`). Default mode is **Realtime** (`src/simulation/clock.rs:143-151`). Advances are journaled `Clock { now_ms }` commands (`src/exchange/envelope.rs:859`; `src/state.rs:2529-2561`). Step entry points are library calls only: `advance_clock_step`, `advance_clock_to`, `step_session` (`src/state.rs:2529,2546,2985`); no REST/WS clock control route exists and concurrent advances are not serialized (`src/state.rs:2518-2528`).
- **Leaf clock gap**: `Day` / `GTD` admission still resolves against the leaf book's default wall clock (`src/exchange/executor.rs:1248-1255`), pinned by an `#[ignore]`d test (`tests/determinism.rs:1871`). The doc comments blame upstream `option-chain-orderbook` 0.7.0 (`src/simulation/clock.rs:43-61`), but the pinned 0.14 already installs an injected `config.clock` on every leaf before it is frozen in `Arc` and cascades `set_clock` (Option-Chain-OrderBook `src/orderbook/book.rs:426-432` at `74e93ec`). fauxchange does not use that API, so the remaining gap is fauxchange integration, not a missing upstream API. One upstream gap does remain: each leaf's `OrderStateTracker` keeps its own default clock, which `set_clock` does not reach (Option-Chain-OrderBook `src/orderbook/book.rs:509-518`; see Option-Chain-OrderBook.md).
- **Seeds**: one run seed derives the lineage id (`src/config.rs:889-903`) and venue-owned streams (latency, persona jitter) via `SplitMix64` (`src/rng.rs:1-20`). fauxchange runs the `optionstratlib` price walk with `WalkParams::seed = None` (`src/simulation/walk.rs:26-35,264`), so it draws from the thread RNG and a same-seed **live** rerun does not regenerate the same path; the path is reproduced only from the journal (`src/simulation/session.rs:36-40`; `README.md:227-229`). This is a fauxchange integration choice, not an upstream gap: OptionStratLib 0.23 (origin/main `ea531437`) runs every built-in kernel on `params.seed` through `with_walk_rng!` (`crates/optionstratlib-simulation/src/simulation/traits.rs:17-31`), including the three fauxchange uses: GBM (`:1053-1057`), mean reverting (`:1110-1111`) and jump diffusion (`:1136-1137`).
- **"Historical replay" is deterministic event re-execution, not market data replay.** Replay and recovery share one algorithm: re-execute every journaled command in sequence order into a fresh registry, with the stored `VenueEvent` as integrity oracle; corruption halts (`src/simulation/replay.rs:10-24`; `src/exchange/recovery.rs:219`). The market maker is muted; its requotes replay from journaled `AddOrder`s (`src/simulation/replay.rs:26-42`). Inputs: native per-underlying streams or a `ScenarioBundle` with a `RunManifest` (seed, clock mode, microstructure fingerprint, pinned dependency versions); version mismatch is a typed reject (`src/simulation/replay.rs:46-60`; `src/simulation/manifest.rs:226-250`). Single epoch only: a snapshot-restore boundary fails stop (`src/simulation/replay.rs:62-73`). Excluded from the oracle: marks, unrealised P&L, Greeks, registry ids, engine clock, OHLC (`README.md:220-230`). No ingestion of external historical tick data was found.
- **Expiry lifecycle**: `ExpirySchedule` is a pure function of operational offsets (default 08:00 expiry, 08:30 settlement UTC) and `now_ms` (`src/simulation/expiry.rs:1-31,42-47,165`); `AppState::run_expiry_roll` issues scoped `MassCancel` + `SetInstrumentStatus(Settling/Expired)` through the sequencer (`src/state.rs:2172`). No production caller found: only tests call it (`src/state.rs:3768,3802`; `tests/market_maker.rs:911`), and the config says "Validated at startup now; not yet consumed" (`src/config.rs:863-869`).

## Persistence, transport and performance

- **DB**: optional PostgreSQL via `sqlx` 0.9 (`Cargo.toml:269`), in-memory when `DATABASE_URL` is unset (`README.md:86-88`). Seven migrations: `executions`, `underlying_prices`, `market_maker_configs`, `system_control`, `accounts`, `journal_headers` + `journal_records`, `fix_session_counters` / `fix_session_outbound` / `fix_session_resets` (`migrations/*.sql`). Journal rows are `(underlying, underlying_sequence, kind in {command, event, epoch}, payload TEXT)` with a unique key (`migrations/20260716120500_journal.sql:42-63`); payload is serialized JSON envelope.
- **REST** (Axum 0.8, `Cargo.toml:122`): 45 routes (`src/gateway/rest/mod.rs:79-250`) covering auth tokens, option hierarchy and chain, contract book/quote/greeks/ohlc, order place/market/cancel/bulk/cancel-all, positions, executions, controls, replay record/export/bundle, admin snapshots. OpenAPI + Swagger UI. OHLC returns an empty list (`README.md:96-97`). CORS layer: not found.
- **WS**: channels `orderbook, trades, quotes, prices, fills` (`src/models.rs:427-435`), plus market maker control; no order entry by design (`src/gateway/ws/mod.rs:3,14`). Post-journal, bounded `tokio::broadcast`, per-instrument `instrument_sequence` separate from the journal sequence; gaps repaired by re-snapshot (`src/subscription.rs:1-40`).
- **FIX 4.4** on IronFix primitives: own TCP acceptor (`src/gateway/fix/acceptor.rs:382`), session FSM (`src/gateway/fix/fsm.rs`, 4746 lines), D/F/G/q/H, ExecutionReport, MarketDataRequest to W/X; disabled by default (`README.md:69-76`). Durable session store in Postgres (`src/gateway/fix/pg_store.rs`).
- **Performance** (all from `BENCH.md`, labelled "DESIGN TARGET comparison", `BENCH.md:10`), release baseline on `v0.1.0` on an Apple M4 Max (`BENCH.md:29-52`): HP-1 sequenced full turn in-memory p50 11.13 µs / p99 31.09 µs / p99.9 77.50 µs; HP-2 WS fan-out N=1000 p99 28.13 µs; HP-3 FIX decode p99 1 000 ns, encode p99 708 ns; HP-4 requote mailbox-wired p99 161.66 µs; HP-5 durable Postgres full turn p50 553.98 µs / p99 709.63 µs. Allocation: 39.27 allocs/op in `UnderlyingActor::handle` (`BENCH.md:58-63`). HP-1 design target is "sub-millisecond (< 1 ms) at p99" (`BENCH.md:142-143`). These numbers predate 0.4.0 dependency bumps.

## Tests and gate state

- Test attributes: 971 in `src/` and 481 in `tests/` (31 integration files), 38 `#[ignore]`, 10 `proptest!` blocks (grep counts). Kinds: unit, integration, golden (`tests/golden/{fix,rest,venue,ws}`), determinism oracle (`tests/determinism.rs`, 63 tests), REST/WS/FIX parity (`tests/parity.rs`), conformance, adversarial corpora (`tests/adversarial/{bundle,journal,seed}`), property, load, recovery, security, Docker smoke. Fuzz targets: `fix_decode`, `journal_bundle_decode`, `rest_json_decode`, `ws_frame_decode` (`fuzz/fuzz_targets/`). Eight benches (`Cargo.toml:530-566`).
- `make pre-push` = `fix fmt lint-fix test check-spanish release readme doc` (`Makefile:155`).
- CI `ci.yml` jobs: fmt, clippy, test (`cargo test --all-features`), build-release, doctests, msrv, golden, determinism, parity, fuzz, migrations, cargo-audit, cargo-deny, image-build, docker-smoke (`.github/workflows/ci.yml:126-495`). `bench-regression.yml` on push/PR plus nightly cron `17 3 * * *` (`.github/workflows/bench-regression.yml:115-127`).
- Release pipeline on tag `v*` (`.github/workflows/release.yml:49-52`): `verify` (ancestor of main, required gates green, `cargo publish --dry-run`), `publish-crate` (idempotent skip if live), `publish-image`, `github-release` (`.github/workflows/release.yml:82-274`).
- CI status of main: latest `CI` run on `ab0eb51` success (run 39309289767, 2026-10-19); previous main run on the 0.4.0 bump failed at `cargo-audit` and `cargo-deny`. Last five `main` runs are nightly `bench-regression`: four success (2026-10-29 to 2026-11-01), one failure (2026-10-28). Releases: v0.3.1 success; v0.4.0, v0.3.0, v0.2.0 failed.

## Dependencies on the other repos

| Repo / crate | Requirement | Resolved | Use | Evidence |
|---|---|---|---|---|
| Option-Chain-OrderBook (`option-chain-orderbook`) | `0.14`, feature `sequencer` | 0.14.0 | options hierarchy, `SymbolParser`, boundary newtypes, `InstrumentRegistry` | `Cargo.toml:45`; `Cargo.lock` |
| OrderBook-rs (`orderbook-rs`) | transitive only | 0.15.0 | matching, fees, STP | `Cargo.lock`; `src/exchange/executor.rs:21` |
| PriceLevel (`pricelevel`) | transitive only | 0.10.2 | price levels, `Hash32` | `Cargo.lock` |
| OptionStratLib (`optionstratlib`) | `0.23`, features `market, simulation` | 0.23.0 | `ExpirationDate`, `OptionStyle`, pricing, Greeks, `WalkType` | `Cargo.toml:85` |
| IronFix (`ironfix-core`, `-tagvalue`, `-dictionary`, `-transport`) | `0.4` | 0.4.1 | FIX framing and vocabulary | `Cargo.toml:335-358` |
| Option-Chain-OrderBook-Backend | none (consolidated, not depended on) | n/a | route surface carried over | `docs/ROADMAP.md:43-49` |
| OptionChain-Simulator | none (absorbed as code) | n/a | stepped sessions | `src/simulation/session.rs:1-12` |

Other notable: `tokio` 1.53.2, `axum` 0.8.9, `sqlx` 0.9.0, `jsonwebtoken` 11, `argon2` 0.6, `dashmap` 6 (`Cargo.toml:72-269`; `Cargo.lock`).

## Overlap with the Xynthex exchange orchestrator

The rows follow the Xynthex vision principles (`docs/plan/vision.md` sections 2 and 4.1 to 4.7 on main) instead of an ad hoc list, and carry no aggregate score. The table is descriptive: it records what fauxchange's code does at `ab0eb51`. It is not a certification that fauxchange has a deterministic core, and under ADR 0001 (MR !4) it informs which pieces are candidates to copy, not a dependency plan.

| Vision principle | fauxchange | Evidence | What Xynthex needs |
|---|---|---|---|
| 4.1 A scheduler owns all ordering | partial | One actor per underlying is the sole writer, but concurrent submitters are ordered by mailbox arrival (`src/microstructure/ingress.rs:14-38`); `UnderlyingActor::handle` can be driven directly for deterministic in-process replay and tests (`src/exchange/actor.rs:450-456,548`) | A discrete-event scheduler that orders every input, agents included |
| 4.1 No wall clock in the core | partial | Sequenced path reads `SimClock` (`src/simulation/clock.rs:269`); default mode is `Realtime` (`src/simulation/clock.rs:143-151`); leaf books keep the default clock because fauxchange installs none (see leaf clock gap above) | A settable clock injected into every book and tracker |
| 4.1 One seeded RNG stream per agent | partial | `SplitMix64` keyed sub-streams per domain: latency, persona jitter (`src/rng.rs:1-20`), crate private (`src/lib.rs:242`); price walk run with `seed: None` (`src/simulation/walk.rs:264`) although OptionStratLib 0.23 supports a seed | Per-agent streams; pass the run seed to the walk |
| 4.1 No unordered-map iteration on observable paths | not audited | `HashMap` in executor and router state (`src/exchange/executor.rs:227-229`; `src/state.rs:556`); the expiry sweep sorts explicitly (`src/exchange/executor.rs:1245-1246`) | Audit, or ordered maps by construction |
| 4.1 External input only through the sequencer, recorded | covers per underlying | Gateways send `VenueCommand` to the actor mailbox (`src/exchange/actor.rs:17-19`); write-ahead append (`src/exchange/actor.rs:21-44`) | Same, for every book of the underlying |
| 4.2 Tape replay exact | covers, single epoch | Re-execution with stored events as oracle (`src/simulation/replay.rs:10-80`); oracle excludes marks, unrealised P&L, Greeks, OHLC (`README.md:220-230`) | Multi-epoch replay; a declared output tape hash |
| 4.2 Re-simulation exact | absent | Walk run with `seed: None` (`src/simulation/walk.rs:264`); arrival-order ingress | Seeded walk (upstream already supports it) and deterministic agent order |
| 4.3 As fast as possible | absent | Modes are `Realtime`, `Accelerated`, `Stepped` only (`src/simulation/clock.rs:98-115`) | Add |
| 4.3 Lockstep | covers, library only | `Stepped { step_ms }`; `advance_clock_step` / `advance_clock_to` are library calls, with no REST/WS route and no serialization of concurrent advances (`src/state.rs:2518-2561`) | Control API; serialized advance |
| 4.3 Paced real time with speed factor | covers | `Accelerated { multiplier }` (`src/simulation/clock.rs:102-106`) | Nothing |
| 4.4 In-process agent API | partial | `AppState::submit` (`src/state.rs:1841`); `MarketMakerEngine` on the sequenced path (`src/market_maker/engine.rs:165`) | Agent trait, scheduler, in-process subscriptions |
| 4.4 Edge protocols (FIX, SBE, WS/REST) | partial | FIX 4.4 on IronFix (`README.md:69-76`); REST (`src/gateway/rest/mod.rs:79-250`) and WS (`src/subscription.rs:1-40`); no SBE; CORS not found | SBE edge; CORS |
| 4.5 Accounts and balances | absent | `AccountRegistry` is auth identity (`src/auth.rs:1615`); no cash balance | Ledger |
| 4.5 Positions, fees, realised and unrealised P&L | covers for options | Exact integer-cents fold per `(account, symbol)` with basis, cash and fees (`src/exchange/stores.rs:603-625`) | Multi-instrument netting, multipliers, settlement-aware positions |
| 4.5 Funding cash flows and settlement | absent | grep `funding` in `src/`: 0 hits; no `Settled` state (`src/simulation/expiry.rs:18-20`) | Add |
| 4.5 Margin | absent | grep `margin` in `src/`: 0 hits | margin-rs reading the ledger |
| 4.6 Index | partial | External index feed into `MarkPriceBook::set_index_price` (`src/exchange/stores.rs:147-154`); the underlying is a simulated reference price, not a book (`src/exchange/envelope.rs:868-881`) | Index from the spot book or the fundamental process, declared per run |
| 4.6 Mark | partial | `MarkPriceBook` wraps the upstream `MarkPriceCalculator`; live only, never journaled (`src/exchange/stores.rs:110-121`) | Declared method; journaled when funding or liquidation reads it |
| 4.6 Settlement price (TWAP) | absent | not found | Add |
| 4.7 Latency, fees and rebates, tick and lot, rate limits, STP | covers | `src/microstructure/mod.rs:25-37`; `FeeConfig { maker_bps, taker_bps }` with negative maker as rebate (`src/microstructure/fees.rs:43-50`); `RateLimitBudgets` (`src/auth.rs:745`) | Extend to non-option books |
| 4.7 Listing, expiry, settlement, series rolls | partial | Seeding then serving, runtime create refused (`src/state.rs:382-387`); expiry roll with no live caller (`src/state.rs:2172`; `src/config.rs:863-869`); no settlement | Journaled listing, rolls and settlement |
| 4.7 Perp funding | absent | grep `perp`, `funding`: 0 hits | Add |
| 2 Instrument set (spot, futures, perp, options) | options only | `src/exchange/symbol.rs:1-8,123`; `src/exchange/instrument.rs:41-54` | Non-option books |

In short: fauxchange is strongest on the edge (REST/WS/FIX), per-underlying journal and tape replay, microstructure configuration and options position accounting. It is weakest, or absent, on re-simulation, the as-fast-as-possible clock, balances, funding, settlement, margin, declared reference prices and non-option instruments.

Answers to the four specific questions:

- **Clock**: injectable and simulated. The sequenced path reads `SimClock` (atomic), never `SystemTime`; stepped mode is deterministic and journaled. Caveats: default is realtime, leaf books read their default clock because fauxchange does not install one (upstream 0.14 supports it), and there is no live clock control API. `Accelerated` covers paced real time and `Stepped` covers lockstep; only as fast as possible is missing.
- **"Historical replay"**: deterministic event replay (re-execution of the journaled command stream with the stored events as oracle), not replay of recorded external market data. The REST `replay/record|export|bundle` routes capture and re-run venue journals.
- **Non-option instruments**: not supported, at type level. The instrument, symbol, router and position keys are option contracts; the underlying exists only as a reference price.
- **Single-writer sequencer**: one tokio actor per underlying with a write-ahead journal and a checked `u64` sequence; total order only within an underlying. Upstream 0.14 also serializes `submit` (see above); the actor adds write-ahead durability, not serialization. Concurrent submissions are still ordered by mailbox arrival, which differs from the vision's single scheduler.

**Verdict: superseded by ADR 0001 (MR !4, decision D1).** Xynthex does not depend on fauxchange and does not extend it; fauxchange is a design reference only. This inventory first proposed "depend on its pieces, do not extend, fork only as a fallback". The decision keeps the "do not extend" half and drops the dependency. The findings that support it stay valid:

1. The options-only model is structural, not a config knob: `Symbol` (option grammar) is the identity inside every order command, the router, positions and journal keys (`src/exchange/envelope.rs:732-760`; `src/state.rs:2595-2617`; `src/exchange/stores.rs:568-583`), and the PRD fixes the universe to options for v1.0 (local doc `docs/PRD.md:288-290`). Adding four instrument kinds means a new envelope schema and touches most of the 75.8k lines.
2. Most of the clearing layer is absent and contrary to the anti-roadmap (`docs/ROADMAP.md:312-313`): balances, funding, settlement, exercise and margin. Positions, fees and exact realised and unrealised P&L do exist (`src/exchange/stores.rs:603-625`), with a live mark (`src/exchange/stores.rs:119`). Building the rest inside fauxchange would change the product's identity as a conformance test venue with frozen REST/FIX surfaces (`docs/ROADMAP.md:255-267`).
3. Its reusable value is in patterns, not types. `UnderlyingActor<J, E, F, C>` is generic over plug-ins but not over the command: `handle` takes `VenueCommand` (`src/exchange/actor.rs:548`) and `JournalRecord` is built from `VenueCommand` / `VenueEvent` (`src/exchange/journal.rs:173-176`). The RNG module is crate private (`src/lib.rs:242`). Only `Cents` / `SignedCents`, `SimClock`, `ExpirySchedule` and `LatencyModel` are public and option agnostic.
4. A fork would inherit large surfaces Xynthex does not need first (FIX session FSM, 4.7k lines; JWT/Argon2 auth, 4.2k lines; conformance harness) and would drift from upstream fixes.
5. Dependency cost. The only cargo feature is `dhat-heap` (`Cargo.toml:406-417`), so axum, sqlx, utoipa-swagger-ui, jsonwebtoken (aws-lc-sys), argon2 and IronFix are mandatory. The zip fix for RUSTSEC-2026-0367/0368/0369 is a `[patch]` that only affects builds from this repository (`Cargo.toml:570-583`), and crates.io 0.4.0 was published before it, so a downstream user inherits the advisories. It has no reverse dependencies.

Practical shape under ADR 0001: Xynthex owns its orchestrator with an instrument-aware command envelope and one actor for the one underlying. It builds on the base crates (`orderbook-rs`, which already has `Clock` and `sequencer/`; `option-chain-orderbook`; `optionstratlib`; IronFix). Pieces of fauxchange may be copied into Xynthex or into those upstream crates when useful, noting the source commit (`ab0eb51` for this inventory); fauxchange is never a dependency. fauxchange stays untouched; it remains useful as an external options venue for testing Xynthex FIX/REST clients.

## What Xynthex could reuse

Nothing as a dependency (ADR 0001). The items below are **candidates to copy** into Xynthex or into an upstream repo when useful, noting the fauxchange source commit (`ab0eb51` here) in the copy. Where a type is crate private or bound to `VenueCommand`, copying means porting the pattern.

- `SimClock` + `VenueClock` trait (`src/simulation/clock.rs:198`; `src/exchange/actor.rs:76`): stepped mode is already a deterministic injected clock.
- `SplitMix64` keyed seeded streams (`src/rng.rs`): crate private (`src/lib.rs:242`), so a pattern only.
- Money newtypes `Cents`, `SignedCents`, `Notional` with checked arithmetic (`src/exchange/money.rs`). Caveat: cent granularity may be coarse for some spot prices.
- The actor turn protocol and `VenueJournal` trait shape, `InMemoryVenueJournal` / `PgVenueJournal`, journal SQL schema (`src/exchange/actor.rs:21-44`; `src/exchange/journal.rs:886-949`; `migrations/20260716120500_journal.sql`), as a pattern; the types themselves are bound to `VenueCommand`.
- Recovery-as-re-execution and the `ScenarioBundle` + `RunManifest` idea, including pinned dependency versions in the manifest (`src/simulation/replay.rs`; `src/simulation/manifest.rs:226-250`).
- Seeded latency injection and deterministic ingress reorder (`src/microstructure/latency.rs:122,443`; `src/microstructure/ingress.rs`).
- `ExpirySchedule` as a pure schedule function (`src/simulation/expiry.rs:96-165`).
- Position fold arithmetic (`src/exchange/stores.rs:603-700`), the market maker `OptionPricer` / `Quoter` for option chains (`src/market_maker/pricer.rs`, `quoter.rs`), and the stepped chain synthesis with smile (`src/simulation/session.rs:13-23`).
- Public and option agnostic, should a type ever be worth copying: `Cents` / `SignedCents`, `SimClock`, `ExpirySchedule`, `LatencyModel`. Everything else is bound to `VenueCommand` or crate private.
- WS subscription manager pattern (`src/subscription.rs:409,638`) and the REST/OpenAPI DTO conventions (`src/models.rs`) as references for the frontend API.

## Gaps for Xynthex

| Capability | Status | Evidence |
|---|---|---|
| Spot book (tradable) | absent | underlying is a `SimStep` reference price only (`src/exchange/envelope.rs:868-881`) |
| Dated futures | absent | no future instrument; `Instrument` needs strike + style (`src/exchange/instrument.rs:41-54`) |
| Perpetual swap | absent | grep `perp`: 0 hits |
| Funding | absent | grep `funding`: 0 hits |
| Expiry lifecycle | partial | schedule + roll exist, not wired live (`src/state.rs:2172`; `src/config.rs:863-869`) |
| Settlement / exercise / assignment | absent | `src/simulation/expiry.rs:18-20`; no code found |
| Multi-book under one underlying | partial | many option leaves per underlying actor (`README.md:122-125`); no non-option books |
| Accounts with cash | partial | auth registry plus position cash accumulator only (`src/auth.rs:1615`; `src/exchange/stores.rs:621`) |
| Margin / liquidation | absent | grep `margin`, `liquidat`: 0 hits |
| Pre-trade credit or position limits | absent | grep `position_limit`, `max_position`: 0 hits; only price/tick/lot/qty (`src/exchange/recovery.rs:76,139`) |
| Deterministic clock | partial | stepped `SimClock` present; default realtime; leaves not given the clock that upstream 0.14 can install; no as-fast-as-possible mode; no clock API (`src/simulation/clock.rs:98-151`; `src/state.rs:2518-2528`) |
| Deterministic agent scheduling | partial | live ordering is mailbox arrival (`src/microstructure/ingress.rs:33-38`); `UnderlyingActor::handle` gives a direct in-process drive for replay and tests (`src/exchange/actor.rs:450-456,548`) |
| Same-seed regeneration of the price path | absent in fauxchange | `seed: None` (`src/simulation/walk.rs:264`); upstream OptionStratLib 0.23 supports `WalkParams::seed` |
| Venue-wide total order across actors | absent by design | `src/lib.rs:211-212` (not needed if one actor hosts everything) |
| Multi-epoch replay | absent | `src/simulation/replay.rs:62-73` |
| OHLC bars | absent | `README.md:96-97` |
| CORS for a browser frontend | not found | grep `cors` in `src/`: 0 hits |
| In-process market data subscription for agents | partial | only `FanOut` seam and WS broadcast (`src/exchange/actor.rs:170`; `src/subscription.rs:638`) |

## Suggested upstream issues

Under ADR 0001 these target the base repos or Xynthex itself, never fauxchange. Each item names the fauxchange code that motivates it and, where one exists, the matching issue already proposed in that repo's inventory.

1. **OrderBook-rs: settable simulation clock.** Motivation: fauxchange's stepped `SimClock` (`src/simulation/clock.rs:98-115`) is the shape Xynthex needs, and OrderBook-rs's `StubClock` advances on every read. Scope: a clock whose time is set by the driver. Same as OrderBook-rs.md issue 1.
2. **OrderBook-rs: reference sequencer runner with multi-book events.** Motivation: fauxchange's actor turn loop and `VenueJournal` (`src/exchange/actor.rs:21-44`; `src/exchange/journal.rs:886-949`) show a working single writer; OrderBook-rs has the journal and replay but no runner, no book id and no cross-book sequence. Scope: OrderBook-rs.md issues 2, 3 and 6.
3. **Option-Chain-OrderBook: clock for the order state tracker, and a settable clock.** Motivation: 0.14 already installs an injected clock on every leaf (`src/orderbook/book.rs:426-432` at `74e93ec`), so fauxchange's ignored leaf clock test (`tests/determinism.rs:1871`) is a fauxchange integration gap, not an upstream one. What remains upstream is the per-leaf `OrderStateTracker`, which keeps its default clock (`src/orderbook/book.rs:509-518`), and the lack of a settable clock shared by all leaves. Scope: Option-Chain-OrderBook.md issue 1 and OrderBook-rs.md issue 1.
4. **Option-Chain-OrderBook: journaled lifecycle, settlement and exercise.** Motivation: fauxchange's expiry roll has no live caller (`src/config.rs:863-869`) and there is no settlement anywhere (`src/simulation/expiry.rs:18-20`). Scope: Option-Chain-OrderBook.md issues 3 and 4.
5. **No new OptionStratLib work for seeding.** fauxchange's unseeded walk (`src/simulation/walk.rs:264`, `seed: None`) is an old integration, not a missing API: OptionStratLib 0.23 already honours `WalkParams::seed` for GBM, mean reverting and jump diffusion (`crates/optionstratlib-simulation/src/simulation/traits.rs:17-31,1053-1057,1110-1111,1136-1137`). Xynthex passes its per-run seed there. An incremental step API or an injected RNG is proposed upstream only if a distinct Xynthex requirement (for example, one fundamental process stepped by the scheduler) justifies it.
6. **IronFix: injectable clock for SendingTime and a sans-IO acceptor.** Motivation: fauxchange hand-writes its own acceptor FSM and Postgres sequence store on top of IronFix core crates. Scope: IronFix.md issues 1 and 2, so a Xynthex FIX edge does not repeat that work.

Xynthex-owned work (not upstream): an instrument-aware command envelope; a single actor hosting spot, futures, perp and option books; deterministic in-process submission order instead of mailbox arrival (`src/microstructure/ingress.rs:33-38`; fauxchange's direct `handle` drive, `src/exchange/actor.rs:450-456`, shows the shape); a stepped clock control API; a cash ledger with a pre-trade risk hook; funding; margin; CORS for the browser frontend. The candidates to copy listed in the reuse section land here, each copy noting its fauxchange source commit.

Observations for fauxchange's own maintainers, outside Xynthex scope: the tracked `docs/ROADMAP.md:15-20` still describes v0.0.1 while the design docs are gitignored (`.gitignore:3`), and the v0.4.0 release pipeline failed at `cargo-audit`, so no 0.4.0 image was pushed.
