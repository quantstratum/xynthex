# market-maker-rs inventory (for Xynthex)

Snapshot: GitHub `joaquinbejar/market-maker-rs` `main` at `5213456` (2026-10-19), inspected 2026-11-01. Read only; paths are relative to the repo root.

## 1. Purpose

A Rust library of quantitative market making building blocks: Avellaneda-Stoikov and a GLFT-style extension as pure pricing formulas, plus grid, adaptive spread and depth-based sizing helpers (`src/lib.rs:24-30`). Around them it ships risk components (limits, circuit breaker, drawdown, alerts, correlation/VaR), analytics (VPIN, order flow, intensity estimation, Prometheus), a single-instrument tick backtester, an async exchange connector abstraction with mock and OrderBook-rs implementations, and feature-gated options/chain modules built on OptionStratLib and Option-Chain-OrderBook (`src/lib.rs:56-78`). It is a toolkit, not a running market maker: no component wires strategy, book events, order placement and fills into a loop (examples do that by hand, e.g. `examples/real_time_simulation.rs`).

## 2. Version and crates.io status

- `Cargo.toml:3`: version `0.6.0`, edition 2024, license MIT.
- Features (`Cargo.toml:56-66`): `default = []`; `serde`; `prometheus` (prometheus, hyper, tokio); `options` (optionstratlib, chrono); `chain` (option-chain-orderbook + `options`); `data-feeds` (tokio); `api` (axum, utoipa, tower-http, tokio, `serde`); `persistence` (tokio); `multi-underlying` (`serde`); `events` (tokio, `serde`).
- crates.io (`/api/v1/crates/market-maker-rs`): max_version `0.6.0`, published 2026-10-19T16:16Z, not yanked; earlier 0.5.0 (2026-10-10), 0.4.0 (2026-09-18), 0.3.0 (2026-01-01); 1695 total downloads.
- Latest commit on `main`: `52134566dbf09c87b61be0e0c7ff54aa1343a924`, 2026-10-19 18:16 +0200, "chore(deps): optionstratlib 0.23 and option-chain-orderbook 0.14, release v0.6.0 (#73)". Published crate matches HEAD.

## 3. Public API and key types

Modules declared in `src/lib.rs:412-631`; always on: `market_state`, `position`, `strategy`, `risk`, `types`, `analytics`, `execution`, `backtest`, `prelude`. Feature gated: `data_feeds` (`src/lib.rs:498`), `options` (`:525`), `chain` (`:544`), `api` (`:563`), `persistence` (`:585`), `multi_underlying` (`:605`), `events` (`:630`).

| Area | Key items | Location |
|---|---|---|
| A-S formulas | `calculate_reservation_price`, `calculate_optimal_spread`, `calculate_optimal_quotes` (free fns) | `src/strategy/avellaneda_stoikov.rs:80,155,247` |
| A-S trait | `AvellanedaStoikov` (sync), `AsyncAvellanedaStoikov` ("placeholder"), `DefaultAvellanedaStoikov` | `src/strategy/interface.rs:86,211,273`; placeholder note `:182` |
| Config | `StrategyConfig { risk_aversion, order_intensity, terminal_time, min_spread }` | `src/strategy/config.rs:16-37` |
| GLFT | `GLFTConfig`, `PenaltyFunction`, `GLFTStrategy` (stateless assoc fns) | `src/strategy/glft.rs:53,81,227` |
| Grid | `GridConfig`, `GridSpacingType`, `GridStrategy::generate_grid[_with_inventory]` | `src/strategy/grid.rs:34,59,229,323,384` |
| Adaptive spread | `AdaptiveSpreadCalculator`, `OrderBookImbalance`, `TradeFlowImbalance` | `src/strategy/adaptive_spread.rs:392,34,116` |
| Depth sizing | `DepthBasedOffering` | `src/strategy/depth_based.rs:40` |
| Calibration | `RiskAversionCalibrator`, `OrderIntensityCalibrator`, `VolatilityRegimeDetector`, `ParameterOptimizer` | `src/strategy/calibration.rs:257,569,892` |
| Quote | `Quote { bid_price, bid_size, ask_price, ask_size, timestamp }` | `src/strategy/quote.rs:17` |
| Market state | `MarketState { mid_price, volatility, timestamp }`, `VolatilityEstimator` | `src/market_state/snapshot.rs:15`, `src/market_state/volatility.rs:49` |
| Position | `InventoryPosition { quantity, avg_entry_price, last_update }` (no symbol), `PnL` | `src/position/inventory.rs:15`, `src/position/pnl.rs:15` |
| Risk | `RiskLimits`, `CircuitBreaker`, `DrawdownTracker`, `AlertManager`, `CorrelationMatrix`, `PortfolioRiskCalculator`, `HedgeCalculator` | `src/risk/limits.rs:47`, `circuit_breaker.rs:241`, `drawdown.rs:62`, `alerts.rs:644`, `portfolio.rs:167,571,795` |
| Analytics | `VPINCalculator`, `OrderFlowAnalyzer`, `OrderIntensityEstimator`, `LiveMetrics`, `PrometheusMetrics` | `src/analytics/vpin.rs:270`, `order_flow.rs:252`, `intensity.rs:329`, `prometheus_export.rs:89` |
| Execution | `ExchangeConnector` and `MarketDataStream` (async_trait), `OrderRequest`, `Fill`, `OrderBookSnapshot`, `OrderManager`, `MockExchangeConnector`, `OrderBookConnector` | `src/execution/connector.rs:747,850`, `order_manager.rs:335`, `mock.rs`, `orderbook_connector.rs:69` |
| Backtest | `BacktestEngine<S, D>`, `BacktestStrategy`, `HistoricalDataSource`, `MarketTick`, `FillModel` + 4 impls, `MetricsCalculator` | `src/backtest/engine.rs:374,431`, `data.rs:45,248`, `fill_models.rs:189,241,318,487,664`, `metrics.rs:379` |
| Options (`options`) | `OptionsAdapter`, `PositionGreeks`, `PortfolioGreeks`, `OptionsMarketMaker` trait + `OptionsMarketMakerImpl`, `GreeksLimits`, `HedgeOrder`, risk manager | `src/options/adapter.rs:32`, `greeks.rs:34,128`, `market_maker.rs:39,102,218,291`, `risk_manager.rs` |
| Chain (`chain`) | `ChainMarketMaker`, `ChainRiskManager`, `ChainQuoteUpdate` | `src/chain/market_maker.rs:186,94`, `src/chain/risk.rs:130` |
| Multi-underlying | `MultiUnderlyingManager`, `UnifiedGreeks`, `UnifiedRisk`, `CrossAssetHedge` | `src/multi_underlying/manager.rs:19`, `risk.rs:11,60,135` |
| Other | `api` (axum router, `create_router`), `events` (`MarketMakerEvent`), `persistence` (`Repository`, `InMemoryRepository`), `data_feeds` (`MarketDataFeed`, `MockDataFeed`) | `src/api/mod.rs:34`, `src/events/types.rs:15`, `src/persistence/mod.rs:29-30`, `src/data_feeds/mod.rs:31-32` |

### Strategies: engine or formulas?

- **Avellaneda-Stoikov**: formulas only. `r = s - q·γ·σ²·(T-t)` (`src/strategy/avellaneda_stoikov.rs:111-114`); `δ = γ·σ²·(T-t) + (2/γ)·ln(1+γ/k)` (`:185-195`). Inputs are passed per call (mid, inventory, γ, σ, time_to_terminal_ms, k). `StrategyConfig.min_spread` exists but `calculate_optimal_quotes` (`:247`) does not take or apply it. Inventory skew is only through the reservation price; no standalone skew module in `src/` (example `examples/inventory_skew.rs`).
- **GLFT**: formulas only, and an A-S variant rather than the GLFT closed form: reservation price adds a heuristic terminal term `q·φ·f(τ)` with Linear/Exponential/Quadratic `f` (`src/strategy/glft.rs:15-25,53-60,302-305`); the spread is the A-S expression with optional dynamic γ (`:356-361`, `:477`). No inventory-dependent asymmetric half spreads, no use of the arrival rate `A`.
- **Grid**: ladder generator (`src/strategy/grid.rs:323,384`), no order state.
- **Adaptive spread**: spread from book imbalance, trade flow and volatility (`src/strategy/adaptive_spread.rs:581,637`).
- **Depth-based**: bid/ask size from inventory and exposure (`src/strategy/depth_based.rs:103,128`).
- **Options MM**: `OptionsMarketMaker` trait computes Greek-adjusted bid/ask, spread add-ons for gamma/vega/theta, and skew multipliers from portfolio delta utilization (`src/options/market_maker.rs:218-289`, `:397-470`); spreads are percent based on an `Options` theoretical value via OptionStratLib (`src/options/adapter.rs:48-85`). Formulas, not an engine.
- **Chain MM**: `ChainMarketMaker::refresh_all_quotes` returns `ChainQuoteUpdate`s for every strike and side (`src/chain/market_maker.rs:376-398`) but never submits them to the `ExpirationOrderBook` (only `strike_prices`/`strike_count`/`atm_strike` are called on it, `:379,458,463`). Theo price is a placeholder: `intrinsic + spot/50` (`:403-411`).
- **Calibration**: γ from inventory half-life (`src/strategy/calibration.rs:287`) or history (`:341`); k by log-linear regression `ln P = ln A - k·δ` (`:591`; also online in `src/analytics/intensity.rs:418`, which estimates A and k); volatility regime detection (`src/strategy/calibration.rs:932`); realized volatility simple/EWMA/Parkinson (`src/market_state/volatility.rs:139,216,316`). No implied volatility solver or surface fitting found; an `IVSurface` container exists (see gap 9).

### Direct answers

- **Order book / exchange coupling.** Abstract at the interface level: `ExchangeConnector` (submit, cancel, modify, status, open orders, cancel all, book snapshot, balance) and `MarketDataStream` (subscribe book/trades, `next_orderbook_update`, `next_trade`) at `src/execution/connector.rs:747-877`. Two impls: `MockExchangeConnector` (`src/execution/mock.rs`) and `OrderBookConnector` over OrderBook-rs (`src/execution/orderbook_connector.rs:69`). Strategies do not depend on these traits; nothing in `src/` consumes book events or fills on its own. `OrderManager` tracks order lifecycle and fills when the caller feeds them (`src/execution/order_manager.rs:379,438,475`).
- **Multi-product.** One quoting strategy instance prices one instrument per call. Shared risk exists only as aggregators fed by the caller: `PortfolioGreeks` (`src/options/greeks.rs:128`), `ChainRiskManager` per expiration (`src/chain/risk.rs:130`), `MultiUnderlyingManager` across underlyings (`src/multi_underlying/manager.rs:19`), `PortfolioRiskCalculator` across `AssetId`s (`src/risk/portfolio.rs:571`). Cross-product hedging: delta hedge in the underlying only (`src/options/market_maker.rs:424-448`). Greek limits: `GreeksLimits` (`src/options/market_maker.rs:39-100`), `ChainRiskLimits` (`src/chain/risk.rs:19-90`). Kill switch: `CircuitBreaker::trigger_manual` plus automatic triggers `MaxDailyLoss`, `VolatilitySpike`, `ConsecutiveLosses`, `RapidDrawdown` (`src/risk/circuit_breaker.rs:13-40,451`). PnL attribution: fields only (see gap 10).
- **Time.** Core math takes time as `u64` milliseconds arguments; there is no injectable clock, and several modules read the wall clock (section 7, gap 6).
- **Randomness.** No `rand` crate; one seeded inline LCG (`src/backtest/fill_models.rs:565-572`).
- **Backtest / simulation / metrics.** `BacktestEngine` over `HistoricalDataSource` ticks (`src/backtest/engine.rs:431-466`), fill models (`src/backtest/fill_models.rs`), performance metrics (`src/backtest/metrics.rs`), live metrics and Prometheus exporter with Grafana dashboard (`src/analytics/live_metrics.rs`, `src/analytics/prometheus_export.rs`, `doc/grafana`). No market simulator or agent population.

## 4. Dependencies on related repos

| Crate | Req | Resolved (local lock) | Gate |
|---|---|---|---|
| `orderbook-rs` | `0.15` (`Cargo.toml:39`) | 0.15.0 (pulls `pricelevel` 0.10.2) | always on (not optional); used in `src/execution/orderbook_connector.rs:25` |
| `optionstratlib` | `0.23`, `default-features = false`, `features = ["pricing"]` (`Cargo.toml:45`) | 0.23.0 (pulls `expiration_date` 0.5.0) | feature `options` |
| `option-chain-orderbook` | `0.14` (`Cargo.toml:47`) | 0.14.0 | feature `chain`; uses `ExpirationOrderBook` (`src/chain/market_maker.rs:8`) |

crates.io 0.6.0 dependency metadata confirms the same three reqs and optionality. Not used: OptionChain-Simulator, tessera-rl, arbitrage-rs, margin-rs (no references in `Cargo.toml` or `src/`).

Reverse deps: crates.io lists one, `quotebook-maker` 0.1.1. No `Cargo.toml` in the sibling clones (OptionStratLib, OptionChain-Simulator, a private frontend, tessera-rl) references `market-maker-rs`.

## 5. Tests and gate state

- Tests are inline unit tests: 738 `#[test]` + 54 `#[tokio::test]` across `src/`. `tests/integration_tests.rs` is 9 lines with an empty module (`tests/integration_tests.rs:6-9`): 0 integration tests. One bench: `benches/quote_generation.rs`.
- Makefile gates: `test` = `LOGLEVEL=WARN cargo test` (default features only, `Makefile:21-22`); `fmt-check` = `cargo +stable fmt --check`; `lint` = `cargo clippy --all-targets --all-features --workspace -- -D warnings` (`Makefile:36-37`); `check: test fmt-check lint` (`:50`); `pre-push: fix fmt lint-fix test readme doc` (`:62`). CI workflows call `make build`, `make fmt`, `make lint`, `make test` (`.github/workflows/*.yml`) plus semver, and `cargo tarpaulin --all-features --workspace` on push to main (`.github/workflows/code_coverage.yml:40-43`), so feature-gated unit tests do run in CI through the coverage job.
- CI on `main` (`gh run list --branch main --limit 5`): Lint, Format Check, Build, SEMVER, Run Tests all `success` on the v0.6.0 push, 2026-10-19T16:16Z.
- Local run: `cargo test --all-features` (separate target dir) exit 0: lib 792 passed, 0 failed; integration 0; doc tests 159 passed, 26 ignored. Completed well under 5 minutes.

## 6. What Xynthex could reuse as is

- Pure pricing functions with explicit time arguments: A-S (`src/strategy/avellaneda_stoikov.rs`), GLFT variant (`src/strategy/glft.rs`, takes `current_time` as `u64`), grid, adaptive spread, depth sizing. All `Decimal`, no hidden clock, suitable for agents on a deterministic clock.
- Estimators that take timestamps as parameters: `OrderIntensityEstimator::estimate(current_time)` (`src/analytics/intensity.rs:418`), `VolatilityEstimator`, calibrators, VPIN and order flow analytics.
- Risk components driven by caller timestamps: `CircuitBreaker::record_trade(pnl, timestamp)`, `update_volatility`, `trigger_manual` (manual kill switch), `check_cooldown(current_time)` (`src/risk/circuit_breaker.rs:387,432,451,482`); `DrawdownTracker::update(equity, timestamp)` (`src/risk/drawdown.rs:184`); `RiskLimits::check_order` (`src/risk/limits.rs:156`); `OrderManager` methods take `timestamp`/`current_time` (`src/execution/order_manager.rs:475,590,606`).
- `PortfolioGreeks` aggregation with `Add/Sub`, dollar Greeks, `shares_to_hedge` (`src/options/greeks.rs:128-318`).
- `PortfolioRiskCalculator` (variance, VaR, marginal contribution) and `HedgeCalculator` (hedge ratio, best hedge, residual risk) for cross-instrument hedging research (`src/risk/portfolio.rs:596-909`).
- `MetricsCalculator` / `PerformanceMetrics` (Sharpe, Sortino, Calmar, drawdown) for agent scoring (`src/backtest/metrics.rs:263,379`).
- `ProbabilisticFillModel` is seeded and resettable (`src/backtest/fill_models.rs:487-521,607-608`), but see the RNG bug below.

## 7. Gaps for Xynthex

1. **No instrument model beyond spot and options.** No futures, perpetual swap, funding, basis or margin types (grep for `futures|perpetual|funding|margin` in `src/` finds only `HedgeType::Futures` at `src/options/market_maker.rs:157`, which nothing constructs).
2. **No shared inventory across instruments of one underlying.** `InventoryPosition` has no symbol (`src/position/inventory.rs:15-26`); `MultiUnderlyingManager` is keyed by underlying symbol and expects Greeks pushed in from outside (`src/multi_underlying/manager.rs:212`). Spot + 5 futures + perp + 8 chains on one underlying has no container.
3. **Cross-product hedging is suggestion only.** Options/chain hedges emit `HedgeOrder::underlying` sized from portfolio delta (`src/options/market_maker.rs:424-448`, `src/chain/risk.rs:232`); cross-asset hedges use a correlation and price-ratio heuristic with hard-coded thresholds (`src/multi_underlying/manager.rs:298-350`). No hedge with futures/perp, no basis or funding cost.
4. **Not an engine.** No component consumes book events, places orders and processes fills. `MarketDataStream` is a trait only (`src/execution/connector.rs:850`). `OrderBookConnector` reports market orders as `Filled` at `request.price` or zero (`src/execution/orderbook_connector.rs:272`), limit orders as `Open` with zero fill even if they cross (`:284-300`), and `get_order_status` returns `Open` whenever the order is in the book (`:459`); no fill stream. It wraps a single `DefaultOrderBook` per connector (`:69-101`).
5. **Connector is async.** `ExchangeConnector` uses `async_trait` (`src/execution/connector.rs:747`), which fits a live venue; a single-thread deterministic step loop needs a sync interface.
6. **Wall clock in several places.** `std::time::SystemTime::now()` in `src/multi_underlying/types.rs:180-185` (used by every state update, `:34,104,133,141,148`), `src/events/broadcaster.rs:419-421` (plus `tokio::time::interval` at `:294,317,405`), `src/persistence/types.rs:350-352`, `src/api/types.rs:276-278`, `src/api/state.rs:362-364`, `src/data_feeds/mock.rs:101,130`; `orderbook_rs::current_time_millis()` in `src/execution/orderbook_connector.rs:246-248`. Transitively, OptionStratLib's `expiration_date` 0.5.0 computes `get_years` for `ExpirationDate::DateTime` against `Utc::now()` (`~/.cargo/registry/.../expiration_date-0.5.0/src/convert.rs:26,83`), used by `OptionsAdapter::time_to_terminal_ms` (`src/options/adapter.rs:101-111`). No injectable `Clock` trait found. `MockExchangeConnector` has its own simulated time (`src/execution/mock.rs:178,195,213-224`).
7. **Randomness.** No `rand` dependency; the only RNG is an inline LCG in `ProbabilisticFillModel::next_random` (`src/backtest/fill_models.rs:565-572`). It returns `(next >> 33) as u32 / u32::MAX`, so values lie in [0, 0.5): fill probabilities are biased upward. `MockConfig.failure_rate` is read by `should_fail()` (`src/execution/mock.rs:249-257`, called at `:331,372,496`), which is deterministic and counter based (every order whose counter mod 100 falls below the threshold fails). `latency_ms` is inert: `simulate_latency` is a documented no-op (`:240-246`).
8. **Backtester is single instrument and crude.** `BacktestEngine` fills only when the tick crosses the quote (`src/backtest/engine.rs:541-556`), always at `default_order_size` ignoring quote sizes (`:571`), books fill cash flow into `realized` ("Simplified: just track the cash flow", `:588`) while marking `unrealized = quantity * mid` and `total = realized + unrealized` (`:493-495`); total PnL and equity are therefore mark to market and correct, but the realized/unrealized split is mislabelled, and does not use any `FillModel` (no reference in `engine.rs`). Library offers no `BacktestStrategy` impl for A-S or GLFT (impls only in tests/docs, `src/backtest/engine.rs:738,762`).
9. **Options pricing is thin.** Chain theo is a placeholder (`src/chain/market_maker.rs:403-411`). An `IVSurface`/`IVPoint` container exists with exact point lookup only (`src/data_feeds/types.rs:163,202,243`), served by `MarketDataFeed::get_iv_surface`/`subscribe_iv_surface` (`src/data_feeds/feed.rs:126,137`), but it has no interpolation or fitting and the chain market maker does not use it; no smile model, no implied vol calibration; prices in chain module are `u64` with `f64` round trips (`:352-356`, `src/options/adapter.rs:110`).
10. **PnL attribution is not computed.** `PnLResponse` has `delta_pnl`, `gamma_pnl`, `theta_pnl`, `vega_pnl` and `edge_pnl`, documented as P&L attribution (`src/api/types.rs:245-272`, feature `api`), stored by `ApiState::update_pnl` (`src/api/state.rs:338-357`); the caller pushes the values in and nothing in the crate computes them. No per-product decomposition.
11. **No RL interface.** No observation/action/reward abstraction or environment trait found; the GLFT here is not the closed-form GLFT used as an RL baseline.
12. **No integration tests** (`tests/integration_tests.rs:6-9`). `make test` runs default features only (`Makefile:22`); feature-gated unit tests run in CI only through the tarpaulin coverage job (`.github/workflows/code_coverage.yml:40-43`).

## 8. Suggested upstream issues

1. **Add an injectable `Clock` trait and remove `SystemTime::now()` from library code**: deterministic simulation needs every timestamp supplied by the caller (gap 6).
2. **Fix `ProbabilisticFillModel::next_random` range (returns [0, 0.5))**: shift by 32 or divide by `2^31`; current bias inflates fill rates (`src/backtest/fill_models.rs:570-571`).
3. **Wire `FillModel` into `BacktestEngine` and honor quote sizes**: crossing-only fills at a fixed size make backtests meaningless for MM research (`src/backtest/engine.rs:541-571`).
4. **Fix the backtest realized/unrealized split**: total PnL is mark to market and correct, but `realized` holds cash flow and `unrealized` holds `quantity * mid`, so neither component means what its name says (`src/backtest/engine.rs:493-495,588`).
5. **Add a sync `ExchangeConnector` variant or a step-based connector trait**: lets the crate run inside a single-thread deterministic event loop.
6. **Report fills from `OrderBookConnector` (trade listener / match results)**: today limit fills are invisible and market fills use the request price (`src/execution/orderbook_connector.rs:272,284-300,459`).
7. **Introduce an instrument model (spot, dated future, perpetual with funding, option) and a per-underlying multi-instrument inventory**: prerequisite for quoting a product family with shared risk (gaps 1-2).
8. **Delta hedge with futures and perps, including basis and funding cost**: `HedgeType::Futures` exists but is unused (`src/options/market_maker.rs:157`).
9. **Implement closed-form GLFT quotes (asymmetric, inventory-dependent half spreads using A and k)**: current `glft.rs` is A-S plus a terminal penalty heuristic.
10. **Replace chain placeholder theo with OptionStratLib pricing and an interpolated vol surface input**: `intrinsic + spot/50` is not usable for quoting (`src/chain/market_maker.rs:403-411`); the existing `IVSurface` has exact point lookup only and is not wired into the chain market maker.
11. **Compute Greek-based PnL attribution behind the existing `PnLResponse` fields**: the fields exist (`src/api/types.rs:245-272`) but are caller supplied; add a calculator (delta, gamma, vega, theta, carry, spread capture) and per-product breakdown for research reporting.
12. **Use or remove `MockConfig.latency_ms`**: `simulate_latency` is a no-op (`src/execution/mock.rs:240-246`); `failure_rate` is used by `should_fail()` (`:249-257`).
13. **Add real integration tests and make `make test` use `--all-features`**: `tests/integration_tests.rs` is empty; the Run Tests job (`make test`) uses default features, so feature-gated tests run only inside the tarpaulin coverage job (`.github/workflows/code_coverage.yml:40-43`), and a local `make pre-push` never runs them.
