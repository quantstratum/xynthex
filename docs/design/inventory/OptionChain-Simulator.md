# OptionChain-Simulator inventory (for Xynthex)

Snapshot: GitHub `joaquinbejar/OptionChain-Simulator` `main` at `fe8f934` (2026-10-19), inspected 2026-11-01. Read only; paths are relative to the repo root.

## 1. Purpose

OptionChain-Simulator is a **REST service** (actix-web) that walks one underlying with a seeded stochastic process and serves option chains priced from that walk, step by step, on demand (`Cargo.toml:12`, `src/lib.rs:1-60`). It exposes two parallel surfaces: v1 (`/api/v1/chain`) serves one expiry per session and stamps responses with the wall clock; v2 (`/api/v2/simulations`) serves a rolling inventory of absolute expirations on a simulated clock (`src/lib.rs:4-9`). It is primarily a service, not a library: it ships `src/main.rs`, `Docker/Dockerfile`, `Docker/docker-compose.yml` (Redis, MongoDB, ClickHouse, backend; lines 58-139), `infrastructure/clickhouse/` SQL, `scripts/` and GHCR image publishing (`.github/workflows/docker-publish.yml`). The core `domain` module is private (`src/lib.rs:1575`).

## 2. Version and crates.io status

- `Cargo.toml:3`: `version = "0.4.0"`, edition 2024, `rust-version = "1.89"`.
- crates.io (`/api/v1/crates/optionchain_simulator`, queried 2026-11-01): max_version `0.4.0`, max_stable `0.4.0`, updated 2026-10-19T16:12:09Z, 2271 downloads. Reverse dependencies on crates.io: 0.
- Latest commit on main: `fe8f934be75c6c35edf74d9de397fb605c348895`, 2026-10-19 18:11:49 +0200, "chore(deps): optionstratlib 0.23 and v0.4.0 (#160)".
- `Cargo.lock` is gitignored (`.gitignore`: `Cargo.lock`, `**/Cargo.lock`).

## 3. Public API and key types

HTTP endpoints (`src/api/rest/routes.rs`):

| Method | Path | Line |
|---|---|---|
| POST, GET, PUT, PATCH, DELETE | `/api/v1/chain` | `routes.rs:97-102` |
| POST | `/api/v1/chain/step` | `routes.rs:104` |
| GET | `/health`, `/ready`, `/metrics`, `/favicon.ico` | `routes.rs:107-110` |
| GET | `/swagger-ui/...`, `/api-docs/openapi.json` | `routes.rs:112` |
| POST | `/api/v2/simulations` | `routes.rs:162` |
| GET, DELETE | `/api/v2/simulations/{id}` | `routes.rs:164-166` |
| GET | `/api/v2/simulations/{id}/snapshot` (peek) | `routes.rs:169` |
| POST | `/api/v2/simulations/{id}/step` (serve then advance) | `routes.rs:172-173` |
| GET | `/api/v2/simulations/{id}/export` (json, csv, arrow, packed) | `routes.rs:176-177`, `src/api/rest/export.rs:158-160` |

Library surface (what a Rust consumer can actually reach):

- `api`: `start_server`, request types `CreateSessionRequest`, `UpdateSessionRequest`, `CreateSimulationRequest`, response types (`src/api/mod.rs:3-23`).
- `session`: `SessionManager` (v1, public `create_session`, `get_next_step`, `peek_current_step`; `src/session/manager.rs:40-375`), `SimulationManager` (v2), `Session`, `SessionV2`, `SimulationParameters`, `SimulationParametersV2`, `SimulationMethod` (alias of OptionStratLib `WalkType`, `src/session/model.rs:6`), `ExpirationSchedule`, `ExpiryRule`, `ExpiryRuleKind`, `CalendarVersion`, `StrikeLadder`, in-memory and Redis stores (`src/session/mod.rs:77-89`).
- v2 operations `create`, `peek`, `advance` are `pub(crate)` (`src/session/manager_v2.rs:460,500,524`), so v2 is usable only through HTTP.
- `infrastructure`: ClickHouse, Redis, MongoDB clients and repositories, metrics (`src/infrastructure/mod.rs:10-49`).

Internal simulation types (private `domain`, `src/domain/mod.rs`):

- `Walker` (`src/domain/walker.rs:86`): seeded `WalkTypeAble` implementation.
- v1 `Simulator` (`src/domain/simulator.rs:161`): caches one OptionStratLib `RandomWalk<Positive, OptionChain>` per session (`simulator.rs:546-550`).
- v2 `FactorTape` / `FactorRow { step, simulated_at, spot, base_volatility }` (`src/domain/factors.rs:101-126`): the market path, one small row per step.
- v2 `RollingPlanner` (`src/domain/expiry.rs:815` `active_at`), `SeriesBuilder` and `SeriesSnapshot { step, simulated_at, spot, base_volatility, chains: Vec<ExpiryChain> }` (`src/domain/series.rs:110-121,178,243`).
- `SpreadModel` per contract (`src/domain/spread.rs:117`), `PinnedLadder` (`src/domain/ladder.rs:78`).

## 4. Dependencies on related repos

- `optionstratlib = "0.23"` (`Cargo.toml:68`) and `positive = "0.8"` (`Cargo.toml:69`). OptionStratLib clone is at workspace version 0.23.0 (`OptionStratLib/Cargo.toml:227`), so they are aligned.
- No dependency on OrderBook-rs, Option-Chain-OrderBook, market-maker-rs, tessera-rl, arbitrage-rs or margin-rs (not found in `Cargo.toml`).
- Reverse deps: crates.io reports 0. In the sibling clones, `market-maker-rs/Cargo.toml:45` depends on `optionstratlib 0.23` (optional, `pricing` feature) but not on this crate; tessera-rl: not found. A private frontend consumes the REST API (v2 `/api/v2/simulations`, written against 0.2.0). IronCondor is named as a downstream HTTP consumer (`src/lib.rs:343,850`; `src/api/rest/arrow_export.rs:3`).

## 5. Tests and gate state

- Test attributes (`#[test]` plus `#[tokio::test]`): about 881 in `src/`, 16 in `tests/v1_contract.rs`, 61 in `examples/integration/tests/` (12 files; these hit a deployed service via `OCS_INTEGRATION_BASE_URL`, `Makefile:94-98`).
- `cargo test --lib` run on a scratch copy (not in the clone): **948 passed, 0 failed, 32 ignored**, 7 s test time, about 40 s wall including build.
- Ignored tests need live services: 17 Redis, 9 ClickHouse, 4 MongoDB, 1 fixture regeneration, 1 measurement, 32 in total (`grep '#[ignore' src`).
- Golden fixture of every walk kernel at seed 7 (`src/domain/golden_tape.rs:1-30`, `src/domain/fixtures/walk_kernels.json`).
- Makefile gates: `test` (`cargo test`, line 85), `fmt-check` (117), `lint` (`clippy --all-targets --all-features -D warnings`, 122), `check: test fmt-check lint` (136), `pre-push: fix fmt lint-fix test readme doc` (148), `coverage` (165), `test-integration` (95), `test-mongo-upgrade` (107).
- CI on main (`gh run list`): CI success and Docker image success on 2026-10-19 (#160 push); scheduled "Integration (deployed service)" success on 2026-10-12, 10-19 and 10-26. CI job `integration_live_services` starts MongoDB, Redis and ClickHouse service containers (`.github/workflows/ci.yml:52-76`).
- External services: the binary requires Redis (sessions, v2 store, tape cache, pricing gate; `src/main.rs:164`) and MongoDB (`init_mongodb().await?`, `src/main.rs:178`); ClickHouse is optional (v1 historical data, v2 snapshot warehouse; `src/domain/simulator.rs:168-184`, `src/infrastructure/config/snapshot.rs:20`).

## 6. Determinism and seeding (with evidence)

- RNG: `Walker` owns `Arc<Mutex<StdRng>>`; `new_with_seed` uses `StdRng::seed_from_u64(seed)` (`walker.rs:97-101`); `Walker::new()` seeds from entropy via `StdRng::from_rng(&mut rand::rng())` (`walker.rs:91-95`). Every stochastic `WalkTypeAble` method is overridden to draw from that RNG (`walker.rs:557-564`); normals are sampled as `f64` and converted to `Decimal` (`walker.rs:105-111`).
- v2: the seed is always set; an absent request seed becomes `rand::rng().random()` and is echoed (`src/session/model_v2.rs:893`). The tape uses `Walker::new_with_seed(parameters.seed)` (`factors.rs:174`) and sets OptionStratLib's own `WalkParams.seed` to `None` because the walker owns randomness (`factors.rs:207`).
- v1: seed generated if absent (`src/session/model.rs:235`), PATCH null regenerates one (`src/api/rest/handlers.rs:211`). `Walker::new()` remains reachable when a stored session has `seed: None` (`simulator.rs:523-524`); historical symbol and date selection falls back to entropy without a seed (`simulator.rs:447-455`).
- Wall clock in the simulation path: v2 `effective_start` defaults to `Utc::now()` when `start_at` is omitted (`model_v2.rs:806`), then is echoed so a replay can pass it. OptionStratLib's `build_chain` stamps a `YYYY-MM-DD` string from `Utc::now()` that reaches no price (`factors.rs:937-950`, `series.rs:40-48`). Chains use `ExpirationDate::Days`, never `DateTime`, to avoid `Utc::now()` in time to expiry (`series.rs:30-37,297`). v1 response `timestamp` is `Utc::now()` (`handlers.rs:44`). `created_at`/`updated_at` are `SystemTime::now()` metadata only (`model_v2.rs:1005`, `model.rs:308`).
- Upstream: OptionStratLib default kernels draw from `rand::rng()` when `seed` is `None` (`OptionStratLib/crates/optionstratlib-simulation/src/simulation/traits.rs:25-30`); `generate_ou_process` is unseeded (`.../simulation/ou.rs:90`); the documented promise is bit for bit only for a fixed `rand`/`rand_distr` version (`.../simulation/params.rs:31-45`).
- Verdict: a v2 run is reproducible bit for bit from (seed, effective_start, parameters) on one build; it is asserted in process (golden tape, `walker.rs:999-1130`, `series.rs` tests) and over HTTP (`examples/integration/tests/reproducibility.rs:1-15`). Across builds it depends on the resolved `rand 0.10` and `rand_distr 0.6`, and `Cargo.lock` is not committed.

## 7. Price and volatility processes

All processes are variants of OptionStratLib `WalkType` (`OptionStratLib/crates/optionstratlib-simulation/src/simulation/model.rs:10-160`); the math is re-implemented here only to inject the seeded RNG ("mirroring optionstratlib's ...", `walker.rs:179,265,385,447`). Upstream public kernels: `garch_walk` (`traits.rs:45`), `heston_walk` (`traits.rs:164`), `telegraph_walk` (`traits.rs:417`), `generate_ou_process` (`ou.rs:82`).

| Process | Available | Here (`src/domain/walker.rs`) |
|---|---|---|
| Arithmetic Brownian | yes | `brownian` :565 |
| GBM | yes | `geometric_brownian` :611 |
| Log returns with optional autocorrelation | yes | `log_returns` :653 |
| Mean reversion (OU) | yes | `mean_reverting` :716, `ou_process` :141 |
| Jump diffusion | yes, additive normal jumps, Bernoulli(lambda dt) approximation, requires lambda dt < 1 | `jump_diffusion` :765-840 |
| GARCH(1,1) with vol path | yes | `garch_walk_seeded` :180 |
| Heston with vol path | yes | `heston_walk_seeded` :266 |
| Custom (mean reverting stochastic vol) | yes | `custom_walk_seeded` :387 |
| Telegraph (two-state regime switching) | yes | `telegraph_walk_seeded` :448 |
| Historical replay | yes; v1 can load from ClickHouse (`simulator.rs:436-470`), v2 needs prices in the request (`factors.rs:373`) | upstream default impl |
| Merton lognormal jumps | not found (the jump size is added in price units, `walker.rs:812-826`) | |
| Bates | not found in either repo | |

## 8. One path, many books?

- v1 is built around one expiry per session: the walk is an OptionStratLib `RandomWalk` of `OptionChain` steps with a single `days_to_expiration` (`simulator.rs:478,497,546-550`), and it stops when that expiry runs out (`factors.rs:11-13`).
- v2 already separates the fundamental path from the instruments: `FactorTape` holds one `(simulated_at, spot, base_volatility)` row per step for the whole horizon (`factors.rs:101-120,253-263`), and `SeriesBuilder::snapshot` prices every live expiry from that same row (`series.rs:243-275,284-305`). The simulated clock is `effective_start + cursor * step_interval_seconds` (`model_v2.rs:714-731`). So one path already feeds several option chains on a shared clock.
- What would need to change for Xynthex: (a) expose the tape and snapshot builder as a public library API, since `domain` is private and v2 operations are `pub(crate)`; (b) derive spot, dated futures and perp marks from the same `FactorRow` (no futures, perpetual or funding code exists: not found); (c) add a rate and borrow curve, since `risk_free_rate` and `dividend_yield` are scalars per simulation (`model_v2.rs:260-262`); (d) add an incremental `next()` API: the tape is built in full up front (`factors.rs:210`) and cannot react to agent flow; (e) drop the need to build a seeding `OptionChain` just to start the walk (`factors.rs:180-186`).

## 9. How the option chain is generated

- Builder: OptionStratLib `OptionChain::build_chain` (`OptionStratLib/crates/optionstratlib-market/src/chains/chain.rs:508`), called once per expiry per step via `factors.rs:955-1058`; premiums from Black-Scholes (`.../chains/optiondata.rs:1052,1067`).
- IV: `adjust_volatility` (`.../chains/utils.rs:921-975`): `factor = 1 + skew_slope*m + smile_curve*m^2` with `m = ln(K/S)`, factor clamped to [0.01, 3.0], IV capped at 200% (`utils.rs:953,969`). Defaults here: `skew_slope = -0.2`, `smile_curve = 0.4` (`simulator.rs:40-43`, used at `factors.rs:981-982`). The ATM vol is the row's `base_volatility` (constant, GARCH/Heston/Custom/Telegraph vol path, or causal realized vol for Historical; `factors.rs:225-249`). The same vol and skew apply to every expiry (`series.rs:294-298`): no term structure.
- Strikes: `chain_size` per side, default 30 (`simulator.rs:37`); `strike_interval` optional, otherwise derived by upstream `strike_step` from days and vol (`chain.rs:529-560`). `StrikeLadder::Rolling` recentres each step, `Pinned` fixes the strikes at creation (`ladder.rs:57-66`).
- Expiries: v1 one relative `days_to_expiration`. v2 `ExpiryRuleKind` Daily (0DTE), Weekly (weekdays), Monthly (last weekday of month), Yearly (`expiry.rs:183-206`), with timezone, expiration time, `CalendarVersion::WeekdaysV1` (weekends only, no holidays; `expiry.rs:136-166`), up to 16 rules and 512 expirations per snapshot (`expiry.rs:72,88`).
- Quotes: mid from the model, then a per contract spread `max(tick, spread + prop*mid + money*|ln(K/S)| + tenor*sqrt(dte/365))` (`src/lib.rs` "The bid-ask spread is per contract"; `spread.rs:163,227`). Volume fixed at 1 (`factors.rs:1024`). Optional full greek set per contract (`factors.rs:1008-1043`).

## 10. What Xynthex could reuse as is

- The seeded `Walker` and its ten process kernels, with the golden tape fixture as a regression guard (`walker.rs`, `golden_tape.rs`).
- The v2 factor tape concept: one underlying path plus per step vol, decoupled from expiries (`factors.rs`).
- `RollingPlanner` and `ExpiryRule` schedules for generating 7-8 option expiries on a simulated clock (`expiry.rs`).
- `SpreadModel` as a baseline "reference quote" or fair value band for agents (`spread.rs`).
- Snapshot export formats for offline research datasets: JSON, CSV, Arrow IPC (only with the `arrow-export` feature, off by default, `Cargo.toml:24`) and `Packed`, a dependency-free columnar block format with extension `.ocsp` (`src/api/rest/export.rs:122-134,161`, `arrow_export.rs`).
- As a black box: the REST service for seeding RL datasets or as an external reference market (needs Redis and MongoDB).

## 11. Gaps for Xynthex

- Not consumable as a library: `domain` private, v2 manager methods `pub(crate)`, binary pulls Redis, MongoDB, actix, ClickHouse, Prometheus.
- No spot book, futures, perpetual, funding, basis or rate curve; no order books at all, quotes are model mids plus a spread.
- Exogenous path only: no price impact or feedback from agent trades; whole tape precomputed.
- Flat vol term structure and one skew/smile for all tenors; no per expiry SVI or smile dynamics.
- No Merton lognormal jumps, no Bates, no multi factor or correlated paths.
- Determinism caveats: `f64` normals converted to `Decimal`, `rand` stream version not pinned by a committed lockfile, v1 still has unseeded fallbacks.
- Step pacing is pull based over HTTP, not a shared deterministic event clock with sub-step event ordering.

## 12. Suggested upstream issues

1. **Extract the seeded walk and factor tape into a public `optionchain-simulator-core` crate**: lets Xynthex depend on the path generator without Redis, MongoDB or actix.
2. **Expose `SimulationManager::create/peek/advance` (or a sync `SeriesBuilder`) publicly**: v2 is only reachable over HTTP today (`manager_v2.rs:460-524`).
3. **Add an incremental `FactorTape::next_row()` iterator**: required for an exchange clock that interleaves agent events with path steps.
4. **Derive futures and perp marks from a `FactorRow` (cost of carry, funding rate)**: one fundamental path feeding spot, dated futures and the perpetual.
5. **Per expiry vol term structure and skew parameters**: today every expiry uses the same `base_volatility`, `skew_slope` and `smile_curve` (`series.rs:294-298`).
6. **Add Merton (lognormal) jumps and Bates to `WalkType`** (upstream in OptionStratLib `simulation/model.rs`): current JumpDiffusion is additive with a Bernoulli approximation.
7. **Commit `Cargo.lock` or pin `rand`/`rand_distr` exactly**: the bit for bit seed contract depends on their streams.
8. **Remove the unseeded fallbacks in v1** (`simulator.rs:454,524`): make a missing seed a validation error.
9. **Stop requiring an `OptionChain` to seed a walk** (`factors.rs:180-186`): allow `WalkParams<Positive, Positive>` style paths for non option instruments.
10. **Holiday calendar version (`weekdays_v2`)**: `WeekdaysV1` has no exchange holidays (`expiry.rs:136-166`).
