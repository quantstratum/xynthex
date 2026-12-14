# Option-Chain-OrderBook-Backend

Pinned at `origin/main` SHA `35f43ea` (commit date 2026-10-19, "release v0.6.0", #163). All `file:line` references are relative to the repo root at that SHA.

## Purpose

An Axum 0.8 REST + WebSocket server that exposes the `option-chain-orderbook` hierarchy (underlying, expiration, strike, call/put book) over HTTP, with a built-in options market maker, a random-walk underlying price simulator, in-memory positions/executions/OHLC, JWT (RS256, x509) auth with a sliding-window rate limiter, OpenAPI via `utoipa`, and optional PostgreSQL via `sqlx` (README.md:12-56, src/state.rs:62-109). It is a live, wall-clock driven demo venue for options only. It has been consolidated into fauxchange (see section 8), which is now the active home for this surface.

## Version and crates.io status

| Crate | Version at SHA | Publishable | crates.io `max_stable_version` / `updated_at` |
|---|---|---|---|
| `option-chain-orderbook-backend` (lib + bin) | 0.6.0 (Cargo.toml:3) | yes | `0.6.0` / `2026-10-19T16:18:28Z` (matches the pinned SHA) |
| `orderbook-client` | 0.4.0 (crates/orderbook-client/Cargo.toml:3) | yes (no `publish = false`) | not published: crates.io returns "crate `orderbook-client` does not exist" |
| `orderbook-tests` | 0.1.0 (crates/orderbook-tests/Cargo.toml:3) | no (`publish = false`, crates/orderbook-tests/Cargo.toml:8) | not published |

Edition 2024 for all three (Cargo.toml:4; crates/*/Cargo.toml:4). License MIT (Cargo.toml:7, LICENSE). Toolchain `stable` (rust-toolchain.toml). `Cargo.lock` is not tracked.

## Public API and key types

### REST (src/api/routes.rs)

42 `.route(` registrations, 49 method handlers (routes.rs:11-149). All behind `auth_middleware` (routes.rs:143-147) except `/health` and the token endpoint. OpenAPI JSON at `/api-docs/openapi.json` and Swagger UI at `/swagger-ui` (src/main.rs:498); `ApiDoc` derive at src/main.rs:94; the test `every_route_is_documented` (src/main.rs:697) enforces that every route in routes.rs appears in the OpenAPI document.

| Group | Routes |
|---|---|
| Health, stats, auth | `GET /health`, `GET /api/v1/stats`, `POST /api/v1/auth/token` (routes.rs:14-20) |
| MM controls | `GET /api/v1/controls`, `POST .../controls/kill-switch`, `.../enable`, `.../parameters`, `GET .../controls/instruments`, `POST .../controls/instrument/{symbol}/toggle` (routes.rs:22-30) |
| Prices | `GET/POST /api/v1/prices`, `GET /api/v1/prices/{symbol}` (routes.rs:32-33) |
| Hierarchy CRUD | underlyings list/create/get/delete; expirations list/create/get; strikes list/create/get; `GET .../volatility-surface`; `GET .../expirations/{exp}/chain` (routes.rs:35-69) |
| Per option book `.../strikes/{strike}/options/{style}` | `GET` book; `POST .../orders` (limit); `POST .../orders/market`; `DELETE/PATCH .../orders/{order_id}`; `GET .../quote`, `.../greeks`, `.../snapshot`, `.../last-trade`, `.../ohlc`, `.../metrics` (routes.rs:71-110) |
| Orders | `GET /api/v1/orders`, `GET /api/v1/orders/{id}`, `POST/DELETE /api/v1/orders/bulk`, `DELETE /api/v1/orders/cancel-all` (routes.rs:112-122) |
| Positions, executions | `GET /api/v1/positions`, `GET /api/v1/positions/{symbol}`, `GET /api/v1/executions`, `GET /api/v1/executions/{id}` (routes.rs:124-131) |
| Admin snapshots | `POST /api/v1/admin/snapshot`, `GET .../snapshots`, `GET .../snapshots/{id}`, `POST .../snapshots/{id}/restore` (routes.rs:133-142) |

Permission per route: `GET/HEAD/OPTIONS` need `Read` and other methods `Trade`, except that everything under `/api/v1/controls` and `/api/v1/admin` (GETs included) and `DELETE /api/v1/underlyings/{u}` need `Admin` (src/api/middleware.rs:116-127). `Permission` enum `Read | Trade | Admin` (src/models.rs:1521).

### WebSocket (`GET /ws`, src/api/websocket.rs)

- Upgrade authenticated by JWT from `Authorization: Bearer` or `?token=` (websocket.rs:432-452).
- Server messages: tagged enum `WsMessage` (`#[serde(tag = "type", content = "data")]`, websocket.rs:45-46) with `quote`, `fill`, `config`, `price`, `connected`, `heartbeat`, `orderbook_snapshot`, `orderbook_delta`, `subscribed`, `unsubscribed`, `error`, `trade`, `batch_subscribed`, `batch_unsubscribed`, `subscriptions` (websocket.rs:48-220).
- Channels: `SubscriptionChannel = orderbook | trades | quotes | prices | fills` (websocket.rs:230-241).
- Client commands (`ClientCommand.action`, websocket.rs:768-789): `subscribe`, `unsubscribe` (channels `orderbook`, `trades`), `batch_subscribe`, `batch_unsubscribe`, `list_subscriptions`, and Admin only `set_spread`, `set_size`, `set_skew`, `kill`, `enable` (websocket.rs:821-925).
- Snapshot and delta messages carry a per symbol monotonic `sequence` (websocket.rs:130, 157; counter map at 358, `next_sequence` at 380).
- Heartbeat every 30 s (websocket.rs:548). Quote, fill, config and price events come from the MM engine broadcast (websocket.rs:465); deltas and trades from `OrderbookSubscriptionManager` broadcast channels of capacity 1000 (websocket.rs:369-370).

### Client crate `orderbook-client` (crates/orderbook-client)

- `OrderbookClient` + `ClientConfig { base_url, timeout, token }` (src/client.rs:39, 62; lib.rs:13-19). Roughly one async method per REST route: hierarchy CRUD, `add_order`, `submit_market_order`, `cancel_order`, `modify_order`, bulk ops, positions, executions, snapshots, controls, prices, greeks, OHLC, metrics, volatility surface, chain, `issue_token` (src/client.rs:126-900).
- `WsClient::connect(url)` plus typed `ClientCommand` builders (src/websocket.rs:290-516). Token goes in the URL query (`ws_url`, src/client.rs:900).
- DTOs are duplicated by hand in `types.rs` (1417 lines); the client does not depend on the server crate (crates/orderbook-client/Cargo.toml).

### Main internal types

`AppState` (src/state.rs:64-109): `Arc<UnderlyingOrderBookManager>` from `option-chain-orderbook`, `MarketMakerEngine`, `Option<PriceSimulator>`, `DashMap`s for `orders`, `positions`, `executions`, `last_trades`, `snapshots`, `surface_cache`, plus `OhlcAggregator` and `JwtAuth`. `MarketMakerEngine` (src/market_maker/engine.rs:285), `MarketMakerEvent` (engine.rs:92), `OptionPricer` (pricer.rs:8), `Quoter` (quoter.rs:68), `PriceSimulator` (src/simulation.rs:238), `OhlcAggregator` (src/ohlc.rs:29), `PositionInfo` (src/models.rs:708), `OrderInfo` (models.rs:573).

## Supported instruments and order types

- Instruments: option calls and puts only (priced with an in house Black-Scholes), addressed `UNDERLYING-YYYYMMDD-STRIKE-STYLE` (src/api/handlers.rs:4410; engine.rs:760). No spot book, no futures, no perpetual (searched src for `future`, `perpetual`, `funding`: not found).
- Hosting: many underlyings, each with many expirations and strikes, all in one `UnderlyingOrderBookManager` (state.rs:172-177). Books are created at startup from `config.toml` `[[assets]]` (symbol, initial price, vol, drift, expirations, `num_strikes`, `strike_spacing`; config.toml:39-75, state.rs:224-257), by REST create endpoints, and implicitly by `get_or_create` on order entry (handlers.rs:1735-1737, 2756). Expirations parse `YYYYMMDD` to 16:00 UTC (state.rs:259-277).
- Order types: limit with TIF `GTC | IOC | FOK | GTD` (`ApiTimeInForce`, models.rs:77-87; mapped at handlers.rs:1713-1732 to `add_limit_order_with_tif_full`, handlers.rs:1746); market by quantity (`MarketOrderRequest`, models.rs:293; handlers.rs:2739-2763); modify price and/or quantity (models.rs:1139); bulk submit with optional `atomic` all or nothing and rollback (models.rs:1209-1214, handlers.rs:3365); bulk cancel; cancel all with filters (models.rs:1307).
- `orderbook-rs` is built with `special_orders` (Cargo.toml:77) but no post only, iceberg, stop or pegged order is exposed by the API (grep: not found).
- Prices and quantities are integer cents / contracts on the book and order DTOs (`u128` price, `u64` qty; README.md:72-84). Exception: `/api/v1/prices` takes float dollars on POST and returns float dollars on GET (only the POST response echoes `price_cents`), converted with `dollars_to_cents` (src/api/controls.rs:422; FrontEnd src/lib/api/client.ts:8-10).

## Matching, clock, event recording and replay

- Matching: none in this repo. Handlers call the upstream `OptionOrderBook` directly (`add_limit_order_with_tif_full`, `submit_market_order`, `cancel_order`), so price/time matching is `orderbook-rs` via `option-chain-orderbook` 0.14 (Cargo.toml:75-77). The upstream `sequencer` feature is not enabled (Cargo.toml:75 has no features; `sequencer` not found in src).
- Fill handling: `record_fills` (handlers.rs:4323) updates positions, last trade, OHLC, execution reports, notifies the MM of its own fills (handlers.rs:4405) and broadcasts WS trades.
- Market maker loop: `MarketMakerEngine::update_price` (engine.rs:373) stores the price, broadcasts `PriceUpdated`, and if enabled calls `requote_symbol` (engine.rs:386-388, 690), which cancels stale quotes and places a fresh bid/ask on every strike, expiration and style of that underlying (engine.rs:690-760, 846, 872). Pricer is an in house Black-Scholes with r = 0.05 and default IV 0.30 (pricer.rs:237-240); quoter base spread 100 bps, base size 10 (quoter.rs:24, 27).
- Price feed: `PriceSimulator::run` (simulation.rs:388) ticks on `tokio::time::interval(interval_ms)` (simulation.rs:403; `interval_ms = 1000`, config.toml:32) and walks prices with OptionStratLib `WalkType` GBM, mean reverting or jump diffusion (simulation.rs:129-152), 43 200 minute steps per regenerated path (simulation.rs:27). External prices can be injected via `POST /api/v1/prices`, which calls `update_price` directly (src/api/controls.rs:415-436).
- Background tokio tasks: price simulation, order cleanup (`interval_seconds` 60, retention 300 s defaults, src/config.rs:394-395), rate limit sweep every 120 s (src/main.rs:54, 375-451). All use a `watch` shutdown channel.
- Clock: wall clock throughout. `chrono::Utc::now()` / `SystemTime::now()` / `Instant::now()` appear 44 times in src and crates; production sites include order timestamps (handlers.rs:1729, 1824), GTD expiry (handlers.rs:1729), time to expiry in the pricer (pricer.rs:201), snapshot ids/time (handlers.rs:475-481), simulator price stamps (simulation.rs:372), rate limiter (middleware.rs:35-40). No injectable clock trait.
- Randomness: simulator walk is unseeded (`seed: None`, simulation.rs:164). Order ids are fresh ULIDs (`Ulid::generate()`, src/ids.rs:11-13), snapshot ids UUID v4 (handlers.rs:476). No seed config key.
- Event recording: none durable. Events are `tokio::sync::broadcast` (MM capacity 1000, engine.rs:334; price capacity 1024, simulation.rs:53), lossy for lagging subscribers.
- Replay: absent. Only admin snapshot/restore of resting orders per book, serialized `orderbook_rs::OrderBookSnapshot` JSON kept in memory, max 16 retained (state.rs:335; handlers.rs:475-790). Positions, executions and MM state are not part of the snapshot.
- Determinism tests use tokio `test-util` paused time for cadence only (Cargo.toml:118-121); there is no reproducible run claim.

## Persistence, transport and performance

- DB: PostgreSQL only (`sqlx` 0.9 with `postgres`, Cargo.toml:83), optional: enabled only when `DATABASE_URL` is set (src/main.rs:304-326). Pool `max_connections(10)`, acquire timeout 5 s (src/db/pool.rs:23-26). Migrations embedded via `sqlx::migrate!` (pool.rs:45).
- Schema (migrations/001_initial_schema.sql): `underlying_prices` (lines 4-14), `market_maker_configs` (22-32), singleton `system_control` (35-47), `executions` (50-62), view `latest_underlying_prices` (70-74).
- What is actually written: only `underlying_prices` (INSERT at src/api/controls.rs:451-464, SELECT at controls.rs:523-533). The MM engine holds a `db` field marked `#[allow(dead_code)]` "reserved for future use" (engine.rs:287-290). `executions`, `market_maker_configs` and `system_control` are created but never written by code (grep of `sqlx::` in src: only controls.rs). Orders, positions, executions and books live only in memory.
- Transport: HTTP/1.1 JSON over Axum, WS JSON text frames. Applied layers are CORS and trace (src/main.rs:499-500; CORS built in src/api/mod.rs:49-61). No compression: the `compression-gzip` feature of tower-http is enabled (Cargo.toml:68) but no `CompressionLayer` is installed in `src/`. Docker compose with `postgres:18-alpine` (Docker/docker-compose.yml:5-6).
- Numbers written in the repo: rate limit 100 requests per 60 s per JWT subject and 10 per IP for the token endpoint (middleware.rs:20, 23; auth.rs:29); max 100 000 tracked rate limit keys (auth.rs:36); volatility surface cache TTL 2000 ms (handlers.rs:1443) because the IV sweep is "a ~1000-candidate Black-Scholes grid search per leg" (state.rs:99-103); simulator tick 1000 ms (config.toml:32). No throughput or latency benchmarks: no `benches/` directory; the Makefile `bench*` targets (Makefile, `bench:` onward) have no target to run. Not found otherwise.

## Tests and gate state

- Unit tests in the server crate: about 307 `#[test]` + 138 `#[tokio::test]` across src (195 of them in src/api/handlers.rs tests module from line 4469).
- Client crate: about 69 `#[test]` (serde and URL building; crates/orderbook-client/src/*/tests.rs).
- Integration: about 58 `#[tokio::test]` in crates/orderbook-tests/tests/*.rs (11 files) that hit a running server at `API_BASE_URL` (crates/orderbook-tests/src/lib.rs:52); not run in CI.
- Makefile `pre-push`: `fix fmt lint-fix test readme doc`, i.e. `cargo fix`, `cargo +stable fmt --all`, `cargo clippy --fix --all-targets --all-features --workspace -D warnings`, `cargo test --lib` (main crate only), `cargo readme > README.md`, `cargo clippy -W missing-docs`. `check` = `test fmt-check lint`.
- CI workflows (.github/workflows): `build.yml` (`make build`, ubuntu-22.04 and latest), `lint.yml` (`make lint`), `format_check.yml` (`make fmt`), `tests.yml` (`make test`), `code_coverage.yml` (tarpaulin on backend + client, Codecov), `semver.yml` (`cargo-semver-checks` on `option-chain-orderbook-backend`).
- CI on main (`gh run list --branch main --limit 5`): all five runs for 35f43ea completed `success` on 2026-10-19 (Build, Lint, Run Tests, Code Coverage, SEMVER). Format Check also ran green on 35f43ea (2026-10-19, `gh run list --workflow 'Format Check'`).

## Dependencies on the other repos

| Repo / crate | Direction | Version |
|---|---|---|
| Option-Chain-OrderBook (`option-chain-orderbook`) | this repo depends on it; provides `UnderlyingOrderBookManager` and the whole book hierarchy | `0.14` (Cargo.toml:75); crates.io latest 0.14.0 |
| OrderBook-rs (`orderbook-rs`) | direct dependency (`OrderId`, `TimeInForce`, `OrderBookSnapshot`), feature `special_orders` | `0.15` (Cargo.toml:77); crates.io latest 0.15.0 |
| PriceLevel (`pricelevel`) | transitive only, via orderbook-rs; referenced in comments (src/ids.rs:8, handlers.rs:1721) | not declared; crates.io latest 0.10.2 |
| OptionStratLib (`optionstratlib`) | direct: `ExpirationDate`, `OptionStyle`, `Positive`, random walks; features `pricing`, `simulation` | `0.23` (Cargo.toml:76); crates.io latest 0.23.0 |
| Option-Chain-OrderBook-FrontEnd | consumer over HTTP/WS only (no Rust dep). The frontend does not read `PUBLIC_API_URL` / `PUBLIC_WS_URL` (listed in FrontEnd .env.example:2,5): it uses relative `/api/v1` and same origin `/ws` (FrontEnd src/lib/api/websocket.ts:409-412), with the Vite proxy in dev (FrontEnd vite.config.ts:13-21) | n/a |
| fauxchange | consolidates this repo by copying code, no Cargo dependency on the backend or the client (fauxchange Cargo.toml) | fauxchange 0.4.0 (ab0eb51) pins `option-chain-orderbook` 0.14 with `sequencer` and `optionstratlib` 0.23 (fauxchange Cargo.toml:3, 45, 85), the same minors as this repo |

What fauxchange absorbed (fauxchange local doc `docs/adr/0001-consolidate-option-chain-orderbook-backend.md`; fauxchange gitignores `/docs` except `docs/ROADMAP.md`, see fauxchange.md): REST routes, handlers, DTOs and OpenAPI (to `src/gateway/rest/`, `src/models.rs`); the `WsMessage` protocol and subscription manager (`src/gateway/ws/`); JWT/x509 auth, `Permission`, rate limiter (`src/auth.rs`); `MarketMakerEngine` / `OptionPricer` / `Quoter` (`src/market_maker/`); `PriceSimulator` + `OhlcAggregator`; sqlx pool and migrations. fauxchange adds what this repo lacks: the upstream `sequencer` enabled with a per underlying actor, a write ahead `VenueEvent` journal and replay driver, a seeded `SplitMix64` RNG (fauxchange src/rng.rs:1-18), a FIX 4.4 gateway, and microstructure config (fauxchange local doc `docs/02-matching-architecture.md:451-470`). Note: fauxchange local doc `docs/02-matching-architecture.md:455-457` says the Backend persists "prices / MM config / kill-switch state / executions"; at 35f43ea only prices are written (see section 6).

## What Xynthex could reuse as is

- Nothing should be taken as a crate dependency from this repo: it is a binary oriented server whose maintained successor is fauxchange. Reuse ideas and small pieces of code; fauxchange is a reference only (ADR 0001), so this repo is not a route to a dependency either.
- The `WsMessage` tagged JSON protocol with channels and per symbol `sequence` (websocket.rs:45-241, 358-390) as a starting shape for the Xynthex web frontend, with one correction: `orderbook_delta` is never emitted for market maker requotes, only for user driven mutations and the maker levels their fills consume (websocket.rs:148-151). A client book replica built from snapshot plus deltas therefore drifts with no sequence gap to detect it. Xynthex must emit a delta for every book mutation, whatever its source.
- REST route taxonomy and DTO conventions (integer cents on book and order DTOs, `UNDERLYING-YYYYMMDD-STRIKE-STYLE` symbols, utoipa OpenAPI with the `every_route_is_documented` guard, main.rs:697).
- `PositionInfo::update` average price and realized PnL logic with checked/saturating arithmetic (models.rs:708-886, `update` at 760), once keyed by account.
- `OhlcAggregator` (src/ohlc.rs) and orderbook metrics/snapshot enrichment handlers (handlers.rs:2475-2738) for frontend data.
- MM quoting skeleton (`Quoter`, cancel and replace per instrument with an O(1) reverse index, engine.rs:305-321) as a reference for a Xynthex market maker agent.
- JWT/permission middleware if Xynthex exposes a networked UI (src/auth.rs, middleware.rs).

## Gaps for Xynthex

| Topic | State | Evidence |
|---|---|---|
| Spot book | absent | Only option books exist; the underlying is a simulated price number, not a book (simulation.rs:238-252, engine.rs:373). |
| Dated futures | absent | No futures instrument or book type in src (grep `future`: only `std::future`). |
| Perpetual swap | absent | Not found. |
| Funding | absent | Not found (no funding rate, index or mark price concept). |
| Expiry lifecycle | absent | Expirations are static config dates (config.toml:49, 61, 71; all already past on 2026-11-01). No expiry event, settlement, exercise or book teardown (grep `settle`, `exercise`: not found). Pricer just computes `dt - Utc::now()` (pricer.rs:197-205), negative after expiry. |
| Multi book, one underlying | partial | Many expirations and strikes per underlying work (state.rs:224-257), so 7 to 8 option chains on one underlying are supported. No cross instrument book types (spot, futures, perp). |
| Accounts | absent | Orders carry no owner (`OrderInfo`, models.rs:573-605); JWT `sub` is used only for rate limiting and logging (middleware.rs:42-60; websocket.rs:460). Positions are one global net per symbol, from the taker side only (handlers.rs:4347-4356, 4438-4467). |
| Margin | absent | No balance, collateral or margin (grep: not found). |
| Deterministic clock | absent | 44 wall clock call sites, tokio interval driven simulator and MM (simulation.rs:403, main.rs:375-451), unseeded walks (simulation.rs:164), ULID ids (ids.rs:12). |
| Event log / replay | absent | Broadcast only; snapshot/restore of resting orders in memory (state.rs:335). Sequencer off. |
| Agents | partial | One built in MM (options quoting only, no hedging); no delta hedger, arbitrageur, noise/informed or RL agent harness; no in process agent API (only HTTP/WS). |
| Persistence | partial | Postgres schema exists but only prices are written (controls.rs:451). |
| Performance figures | absent | No benches or published latency numbers. |

## Suggested upstream issues

Per ADR 0001 (MR !4) Xynthex neither depends on nor extends fauxchange, and this repo is superseded by fauxchange, so Xynthex reuses neither as code. Most gaps found here therefore become Xynthex-owned work or issues in the base crates, not issues in this repo.

1. **Injectable clock and seeded RNG for the venue path.** Motivation: 44 wall clock call sites and `seed: None` (simulation.rs:164). Home: the base crates (OrderBook-rs.md issues 1 and 7, Option-Chain-OrderBook.md issues 1 and 2) and the Xynthex orchestrator; do not retrofit this repo.
2. **Step driven simulation instead of tokio intervals.** Motivation: replayable runs need the simulator and MM to advance on an explicit `step(t)` rather than `interval(1000ms)`. Home: Xynthex orchestrator (agent scheduler on the deterministic clock).
3. **Accounts and per account positions/PnL.** Motivation: multi agent simulation needs ownership. Scope: owner id on orders and executions, positions keyed by `(account, symbol)` for both maker and taker legs. Home: Xynthex; the `PositionInfo` math is a reference.
4. **Non option instruments on one underlying: spot, dated futures, perpetual.** Scope: instrument registry beside the option hierarchy, plain `orderbook-rs` books for spot/futures/perp, one symbol scheme. Home: Xynthex, with Option-Chain-OrderBook.md issue 10 (symbol grammar) and OrderBook-rs.md issue 9 (instrument metadata).
5. **Perpetual funding and mark/index price.** Scope: funding interval, rate formula, settlement into accounts, market data channel. Home: Xynthex.
6. **Expiry lifecycle.** Scope: expiry events on the clock, cancel at expiry, cash settlement against an index, roll in of new expirations. Home: Option-Chain-OrderBook (Option-Chain-OrderBook.md issues 3 to 5) plus Xynthex for cash settlement into accounts.
7. **Margin model.** Scope: initial/maintenance margin per account across spot, futures, perp and options; liquidation. Home: Xynthex.
8. **Persist what the schema promises, or drop it.** Motivation: `executions`, `market_maker_configs`, `system_control` are never written (controls.rs:451 is the only INSERT). Scope: write or remove. Home: this repo (small); outside Xynthex scope.
9. **Shared wire types.** Motivation: `orderbook-client` duplicates DTOs by hand and is not on crates.io. Lesson for Xynthex: generate the frontend and agent client types from one server schema. Home: Xynthex.
10. **Archive notice.** Motivation: avoid two diverging copies. Scope: README pointer stating fauxchange supersedes this repo and which version last synced. Home: this repo; outside Xynthex scope.
11. **Emit book deltas for market maker requotes.** Motivation: `orderbook_delta` skips requotes (websocket.rs:148-151), so a snapshot plus delta replica drifts silently. Scope: emit the resulting level quantity for every mutation, or document that clients must re-snapshot on every `quote`. Home: this repo; outside Xynthex scope, recorded as a lesson for the Xynthex WS protocol.
