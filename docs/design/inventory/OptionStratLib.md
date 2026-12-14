# OptionStratLib inventory (for Xynthex)

Snapshot: GitHub `joaquinbejar/OptionStratLib` `main` at `ea531437` (2026-10-26), inspected 2026-11-01. Read only; paths are relative to the repo root.

## 1. Purpose

OptionStratLib is a Rust library for option pricing, Greeks, option chains, P&L, risk,
strategies, simulation, backtesting and charts (`Cargo.toml:7`). Since 0.22 it is a Cargo
workspace: a facade crate `optionstratlib` that re-exports nine component crates under
`crates/`, one feature per capability (`Cargo.toml:27-102`, `src/lib.rs:1570-1794`).
All prices, strikes, rates and Greeks cross the public API as `rust_decimal::Decimal` or
`positive::Positive`, not `f64` (`crates/optionstratlib-pricing/src/lib.rs:54-57`). Internally some
kernels still use `f64` (see gaps).

## 2. Version and crates.io status

Workspace lockstep version: `0.23.0` (`Cargo.toml:227`). Edition 2024, MSRV 1.89
(`Cargo.toml:228-233`). The only exception is `optionstratlib-visualization`, which pins its
own `version = "0.23.1"` (`crates/optionstratlib-visualization/Cargo.toml:3`); the
CHANGELOG says only that crate was released at 0.23.1 (`CHANGELOG.md:10-14`).

| Crate | Repo version | crates.io max_version | Published |
|---|---|---|---|
| optionstratlib (facade) | 0.23.0 | 0.23.0 | 2026-10-19 |
| optionstratlib-core | 0.23.0 | 0.23.0 | 2026-10-19 |
| optionstratlib-math | 0.23.0 | 0.23.0 | 2026-10-19 |
| optionstratlib-pricing | 0.23.0 | 0.23.0 | 2026-10-19 |
| optionstratlib-simulation | 0.23.0 | 0.23.0 | 2026-10-19 |
| optionstratlib-market | 0.23.0 | 0.23.0 (0.22.2 on 2026-10-18) | 2026-10-19 |
| optionstratlib-analytics | 0.23.0 | 0.23.0 | 2026-10-19 |
| optionstratlib-strategies | 0.23.0 | 0.23.0 | 2026-10-19 |
| optionstratlib-backtest | 0.23.0 | 0.23.0 | 2026-10-19 |
| optionstratlib-visualization | 0.23.1 | 0.23.1 | 2026-10-26 |

Source: `https://crates.io/api/v1/crates/<name>` queried 2026-11-01. Every crate also has
0.22.0 and 0.22.1 published on 2026-10-10. Nothing in the repo is unpublished: the
`[Unreleased]` section of the CHANGELOG is empty (`CHANGELOG.md:8-10`).

Tags (`git tag`): `v0.22.0` (564a74ab, 2026-10-10), `v0.22.1` (e06aefbe, 2026-10-10),
`v0.22.2` (aa9fb55d, 2026-10-18, market only), `v0.23.0` (9578b141, 2026-10-19),
`v0.23.1` (ea531437, 2026-10-26, visualization only). No per-crate tags exist.

Latest commit on main: `ea53143770d40e6fa760845a2c8467dfec3f3e4e`, 2026-10-26 01:14:07 +0100,
"Release optionstratlib-visualization 0.23.1 (#943)". This is also the `v0.23.1` tag.

### 0.22 release hold: current status

The hold is over. Evidence:

- All 68 issues in #498..#564 plus #619 are CLOSED (`gh issue list --state all`); the last one
  closed on 2026-10-10T08:00:58Z. Examples: #498 "M1-01 Remove upper-layer dependencies from
  core model types" closed 2026-10-05; #559 "M8-03 Verify package contents and metadata"
  closed 2026-10-08; #564 "M8-08 Create deferred follow-up issues" closed 2026-10-08; #619
  (hardcoded 0.2 volatility in `calculate_single_point_probability`) closed 2026-10-05 and is
  listed as fixed in `CHANGELOG.md:2119-2120`.
- `0.22.0` is dated 2026-10-10 in `CHANGELOG.md:198` and tagged `v0.22.0` by commit
  "release(0.22.0): date the changelog, drop the draft banner, record the release gates (#917)".
- 0.22.0, 0.22.1, 0.22.2 (market), 0.23.0 and 0.23.1 (visualization) are all on crates.io.
- `gh issue list -R joaquinbejar/OptionStratLib --state open --limit 100` returns zero open
  issues (386 issues in total, highest number #940).

Split issues remaining open: 0. Release evidence lives in `docs/release/0.22/`,
`docs/release/0.23/` (gates, API classification, release notes).

## 3. Public API and key types

Crate layout (source files / lines under `src/`): core 33 / 20.9k, math 36 / 20.7k,
pricing 43 / 38.8k, simulation 18 / 11.2k, market 19 / 24.0k, analytics 51 / 24.0k,
strategies 45 / 67.0k, backtest 10 / 4.1k, visualization 28 / 10.0k.

Core model (`optionstratlib-core`):
- `Options` (one option; fields include `strike_price`, `expiration_date`,
  `implied_volatility: Positive`, `underlying_price`, `risk_free_rate: Decimal`,
  `dividend_yield: Positive`, `exotic_params`): `crates/optionstratlib-core/src/model/option.rs:179`.
- `ExoticParams`: `crates/optionstratlib-core/src/model/option.rs:69`.
- `Position`: `crates/optionstratlib-core/src/model/position.rs:73`; `Trade`: `crates/optionstratlib-core/src/model/trade.rs:129`.
- Multi-instrument legs: `Leg` enum (Option, Spot, Future, Perpetual) at
  `crates/optionstratlib-core/src/model/leg/leg_enum.rs:62`; `SpotPosition` (`spot.rs:64`),
  `FuturePosition` (`future.rs:75`), `PerpetualPosition` (`perpetual.rs:95`), traits
  `LegAble`, `Marginable`, `Fundable`, `Expirable` (`traits.rs:40,156,250,306`).
- Seeded RNG: `deterministic_rng(seed: u64) -> StdRng` at `crates/optionstratlib-core/src/utils/rng.rs:45`.

Pricing (`optionstratlib-pricing`, modules `pricing`, `greeks`, `volatility`):
- Engine dispatcher `GenericPricingEngine { ClosedFormBS, ClosedFormBlack76, MonteCarlo, ClosedFormGK }`:
  `crates/optionstratlib-pricing/src/pricing/unified.rs:74`; `price_option_with` at `:127`; `Priceable` at `:147`.
- `OptionPricing` trait (incl. `calculate_implied_volatility`): `crates/optionstratlib-pricing/src/pricing/option_pricing.rs:81`, impl for `Options` at `:315`.
- Greeks trait `Greeks`: `crates/optionstratlib-pricing/src/greeks/equations.rs:206`; `Greek` struct `:46`; `GreeksSnapshot` `:101`.

Market (`optionstratlib-market`):
- `OptionChain` (symbol, underlying_price, `options: BTreeSet<OptionData>`, risk_free_rate,
  dividend_yield): `crates/optionstratlib-market/src/chains/chain.rs:136`; `build_chain` `:508`;
  `update_greeks` `:1463`; exposures (`gamma_exposure` .. `color_exposure`) `:2474-2677`;
  `get_atm_implied_volatility` `:2419`.
- `OptionData` (one strike row: call/put bid/ask/mid and a single `implied_volatility`):
  `crates/optionstratlib-market/src/chains/optiondata.rs:75`.
- `OptionSeries` (`chains: BTreeMap<ExpirationDate, OptionChain>`): `crates/optionstratlib-market/src/series/model.rs:34`.
- `OptionChainBuildParams` (skew_slope, smile_curve): `crates/optionstratlib-market/src/chains/utils.rs:383`;
  generators `generator_optionchain` (`chains/generators.rs:111`) and `generator_optionseries`
  (`series/generators.rs:126`) behind the `synthetic` feature (`Cargo.toml:62`).
  Caveat: the series term structure is flat. `OptionSeries::build_series` loops over expiries
  and calls `OptionChain::build_chain` with the same `chain_params` (one IV, one `skew_slope`,
  one `smile_curve`) for every expiry (`crates/optionstratlib-market/src/series/model.rs:180-207`),
  and `adjust_volatility` has no time term (`chains/utils.rs:919-974`).

Simulation (`optionstratlib-simulation`):
- `WalkType` variants: Brownian, GeometricBrownian, LogReturns, MeanReverting, JumpDiffusion,
  Garch, Heston, Custom, Telegraph, Historical: `crates/optionstratlib-simulation/src/simulation/model.rs:10-148`.
- `Simulator<X, Y>`: `crates/optionstratlib-simulation/src/simulation/simulator.rs:57`;
  `heston_walk`: `simulation/traits.rs:164`; OU process `generate_ou_process`: `simulation/ou.rs:82`.
- Walk params carry an optional `seed` for reproducible paths: `crates/optionstratlib-simulation/src/simulation/params.rs:29-37`.

Analytics, strategies, backtest:
- P&L: `PnL` (`crates/optionstratlib-analytics/src/pnl/utils.rs:30`), `PnLCalculator` (`pnl/traits.rs:17`), `PnLMetrics` (`pnl/metrics.rs:89`).
- Risk: `SPANMargin` (`crates/optionstratlib-analytics/src/risk/span.rs:25`); `calculate_margin(&Position)`
  (`:137`) takes a single position, so there is no netting even between option legs.
- Risk-neutral density: `RNDAnalysis` (`crates/optionstratlib-analytics/src/analytics/rnd.rs:484`).
- Strategies: `Strategies` trait (`crates/optionstratlib-strategies/src/strategies/base.rs:933`),
  `Optimizable` (`:1530`), `DeltaNeutrality` (`strategies/delta_neutral/model.rs:185`); 23 strategy
  files with concrete structs under `crates/optionstratlib-strategies/src/strategies/`.

### Volatility surface: where it lives and what exists

There is no dedicated volatility-surface type. Volatility code is split across four crates:

- `optionstratlib-pricing::volatility` (facade `optionstratlib::volatility`, `src/lib.rs:1770`):
  traits `VolatilitySmile` (`crates/optionstratlib-pricing/src/volatility/traits.rs:69`, returns a
  `Curve`) and `AtmIvProvider` (`:88`); estimators `constant_volatility` (`utils.rs:52`),
  `historical_volatility` (`:122`), `ewma_volatility` (`:228`), `garch_volatility` (`:446`),
  `simulate_heston_volatility` (`:542`), `uncertain_volatility_bounds` (`:623`), annualisation
  helpers (`:682`, `:735`, `:786`, `:888`).
- `optionstratlib-analytics::metrics`: trait `ImpliedVolatilitySurface::iv_surface(days_to_expiry)`
  (`crates/optionstratlib-analytics/src/metrics/risk/implied_volatility.rs:134`) implemented for
  `OptionChain` at `crates/optionstratlib-analytics/src/metrics/chain.rs:363`. The impl takes a
  single chain and multiplies each strike's IV by `sqrt(days/365)` (`chain.rs:397-410`, doc
  `implied_volatility.rs:106-115`); it does not combine several expiries. Also
  `VolatilitySkewCurve` (`metrics/price/volatility_skew.rs:120`), `SmileDynamicsCurve` /
  `SmileDynamicsSurface` (`metrics/composite/smile_dynamics.rs:93,144`; impl for `OptionChain` at
  `metrics/chain.rs:813`, which builds `iv(T) = max(atm + skew / sqrt(T / 30), floor)` from one chain).
  Both "surfaces" are single-chain heuristics: `iv_surface` returns `sigma * sqrt(T/365)`, a total
  volatility labelled IV, and `SmileDynamicsSurface` scales one skew by `1/sqrt(T/30)`. Neither is
  reusable as a Xynthex volatility surface.
- `optionstratlib-market`: `VolatilitySmile for OptionChain` fills missing IVs by linear
  interpolation on strike (`crates/optionstratlib-market/src/chains/chain.rs:3144-3180`).
  Synthetic chains get their smile from `adjust_volatility`, a quadratic in log-moneyness
  `factor = 1 + skew_slope*m + smile_curve*m^2`, clamped to [0.01, 3.0] and IV capped at 200 %
  (`crates/optionstratlib-market/src/chains/utils.rs:919-974`, formula at `:953`).
- `optionstratlib-math`: generic `Curve` (`crates/optionstratlib-math/src/curves/curve.rs:72`) and
  `Surface` (`crates/optionstratlib-math/src/surfaces/surface.rs:82`) of `Decimal` points.

Parametrisations: SVI, SSVI, SABR not found (grep for `svi`, `ssvi`, `sabr` over all `.rs` and
`.md` returns nothing). The only parametric smile is the quadratic above.

Interpolation (`InterpolationType { Linear, Cubic, Spline, Bilinear }`,
`crates/optionstratlib-math/src/geometrics/interpolation/types.rs:57-73`):
- `Curve`: linear (`curves/curve.rs:929`), bilinear (`:1100`), cubic (`:1242`), natural cubic
  spline via Thomas algorithm (`:1465`, doc `:1440-1470`).
- `Surface`: linear by barycentric interpolation on the three nearest points (`surfaces/surface.rs:1027`,
  doc `:1010-1020`), bilinear (`:1159`), cubic (`:1259`), spline (`:1359`).

Static arbitrage checks (calendar, butterfly, Durrleman g(k)): no explicit check found. A partial
butterfly signal exists inside `RNDAnalysis::calculate_rnd`
(`crates/optionstratlib-analytics/src/analytics/rnd.rs:542-700`), which applies Breeden-Litzenberger
but silently drops negative densities (`:673-675`) and renormalises, so it hides butterfly arbitrage
instead of reporting it. Other "no-arbitrage" logic is the price band check in the IV solver (`crates/optionstratlib-pricing/src/pricing/option_pricing.rs:287-296`,
`crates/optionstratlib-pricing/src/volatility/utils.rs:299-330`) and the binomial `d < e^{r dt} < u`
condition (`pricing/binomial_model.rs:1900`).

Implied vol solver: yes. Shared private solver `solve_implied_volatility`
(`crates/optionstratlib-pricing/src/pricing/iv_solver.rs:68`): Newton on `[MIN_VOLATILITY, 5]`
with bisection fallback, Brenner-Subrahmanyam start, relative step tolerance 1e-13
(`option_pricing.rs:280-286`). Public entry points: `OptionPricing::calculate_implied_volatility`
(`option_pricing.rs:309`), `volatility::implied_volatility` (`volatility/utils.rs:314`),
`volatility::calculate_iv` (`volatility/utils.rs:387`). It inverts Black-Scholes prices only: the
residual calls `calculate_price_black_scholes` (`iv_solver.rs:162-180`), which rejects American and
Bermuda options (`pricing/black_scholes_model.rs:113-120`), so there is no American IV. Black-76 IV
is reachable today by passing F as `underlying_price` and `dividend_yield = r` (cost of carry
`b = 0`), which works only for `r >= 0` because `dividend_yield` is `Positive`.

Term structure: no term-structure type (forward variance, ATM term curve) found. Multi-expiry
data exists only as `OptionSeries` (`series/model.rs:34`) with one `OptionChain` per expiry.

### Pricing models and Greeks

- Black-Scholes(-Merton with q): `black_scholes` (`crates/optionstratlib-pricing/src/pricing/black_scholes_model.rs:90`).
- Black-76 on futures/forwards (`underlying_price` is read as F): `black_76` (`pricing/black_76.rs:108`, doc `:90`).
- Garman-Kohlhagen FX: `garman_kohlhagen` (`pricing/garman_kohlhagen.rs:100`).
- Binomial tree, European and American: `price_binomial` (`pricing/binomial_model.rs:148`).
- American approximation: `barone_adesi_whaley` (`pricing/american.rs:143`).
- Monte Carlo: `monte_carlo_option_pricing` (`pricing/monte_carlo.rs:70`), `price_option_monte_carlo` (`:235`).
- Telegraph process / regime volatility: `pricing/telegraph.rs:119,393,609`.
- Exotics (closed forms): asian, barrier, binary, chooser, cliquet, compound, exchange, lookback,
  power, quanto, rainbow, spread (`pricing/*.rs`, e.g. `barrier.rs:61`, `quanto.rs:73`).
- Heston: as a simulated walk (`simulation/model.rs:86`, `simulation/traits.rs:164`) and a vol
  path simulator (`volatility/utils.rs:542`); no Heston closed form or Fourier pricer found.
- Greeks (closed form): delta, gamma, theta, vega, rho, rho_d, alpha, vanna, vomma, veta, charm,
  color (`crates/optionstratlib-pricing/src/greeks/equations.rs:897-2752`); Black-76 Greeks
  (`greeks/black_76.rs:108-400`); GK Greeks incl. foreign rho (`greeks/garman_kohlhagen.rs:210-567`);
  finite-difference Greeks (`greeks/numerical.rs:56-283`); `calculate_delta_neutral_sizes` (`greeks/utils.rs:195`).
- Cross-instrument Greeks: trait `LegGreeks` (`crates/optionstratlib-pricing/src/greeks/legs.rs:46`,
  re-exported at `greeks/mod.rs:169`) gives delta, gamma, theta, vega and rho for `SpotPosition`,
  `FuturePosition`, `PerpetualPosition` and `Leg` (`legs.rs:102,118,166,194`); perpetual theta is
  minus the funding payment (`legs.rs:189`). This is the base for aggregating Greeks across spot,
  futures, perps and options.

### Futures, perps and margin

- `FuturePosition`: notional, unrealized P&L, `tick_value`, `total_margin_required`, `basis(spot)`
  (futures minus spot), `implied_leverage` (`crates/optionstratlib-core/src/model/leg/future.rs:225-342`).
- `PerpetualPosition`: `MarginType { Cross, Isolated }` (`perpetual.rs:57`), unrealized P&L, ROE,
  `margin_ratio`, `update_funding_rate`, `effective_leverage` (`perpetual.rs:246-402`),
  `initial_margin`/`maintenance_margin` (`:452,456`), `liquidation_price` (`:482`),
  `funding_payment = quantity * mark_price * rate` (`:539`).
- `Fundable` trait: `funding_rate`, `funding_interval_hours` (default 8), `funding_payment`
  (`crates/optionstratlib-core/src/model/leg/traits.rs:250-270`).
- Cost of carry `b = r - q` appears only inside the d1 kernel (`crates/optionstratlib-pricing/src/kernels.rs:68-201`).
- Fair forward/futures price from spot, rates and carry: not found. Funding rate model (premium
  index, mark vs index price): not found. Positions take the rate as an input.
- Margin: `SPANMargin` (`risk/span.rs:25`) scores one position at a time (`calculate_margin(&Position)`,
  `:137`), with no netting even between option legs; per-leg margin above. No portfolio margin across
  spot, futures, perps and options found.

## 4. Dependencies on and from related repos

OptionStratLib depends on none of OrderBook-rs, Option-Chain-OrderBook, OptionChain-Simulator,
market-maker-rs or tessera-rl. Its own external domain crates are `positive 0.8`,
`expiration_date 0.5`, `financial_types 0.3`, `option_type 0.5` (`Cargo.toml:295-298`).

Dependents (sibling clones):
- market-maker-rs: `optionstratlib = { version = "0.23", default-features = false, features = ["pricing"], optional = true }`
  behind feature `options` (`market-maker-rs/Cargo.toml:45,60`); uses `model::option`, `greeks`,
  `pricing::black_scholes_model`.
- OptionChain-Simulator: `optionstratlib = "0.23"` (`OptionChain-Simulator/Cargo.toml:68`); uses
  mostly `utils`, `chains`, `simulation`, `greeks`, `volatility`.
- tessera-rl: no reference to optionstratlib found.

crates.io reverse dependencies (8): option-chain-orderbook 0.14.0 (^0.23), optionchain_simulator 0.4.0,
market-maker-rs 0.6.0, ironcondor 0.10.0, fauxchange 0.4.0, option-chain-orderbook-backend 0.6.0,
optfix 0.2.1 (all ^0.23), chainview 0.2.0 (^0.22).

## 5. Tests and gate state

- `#[test]` / `#[tokio::test]` attributes: about 5,757 in total; 5,506 in `crates/`
  (strategies 1,648, pricing 1,048, analytics 657, core 617, market 553, math 505, simulation 220,
  visualization 187, backtest 71), 70 in `tests/` (13 files), 12 in `examples/`. 21 `proptest!` blocks.
  192 `.rs` files live under `tests/` directories.
- Facade test targets: `tests/unit/mod.rs` and `tests/property/mod.rs` (`Cargo.toml:145-153`);
  cross-component integration member `tests/workspace` (`Cargo.toml:200`).
- Makefile gates: `pre-push: fix fmt lint-fix check-browser-tests test readme doc` (`Makefile:768`);
  `test` runs the facade plus every component with default and all features (`Makefile:22-51`);
  `check: test fmt-check lint scan-banned check-graph check-api-report` (`Makefile:212`); also
  `release-gates` (`:499`), `check-packages` (`:319`), `publish-dry-run` (`:341`),
  `check-components` (`:420`), `check-feature-trees` (`:466`), `public-api-check` (`:737`).
- CI workflows: `.github/workflows/` has api_changes, audit, build, code_coverage, components,
  examples, format_check, lint, public_api, semver, visualization.
- `gh run list --branch main --limit 5`: five scheduled Security Audit runs, all success
  (latest 2026-11-01T00:10Z). The last push to main (ea531437, 2026-10-26) passed Build, Lint,
  Format Check, SEMVER, Public API, Components, Examples and benches, Visualization surfaces,
  Code Coverage and Security Audit.
- `cargo check` and the test suite were not run (large workspace with about 30 members).

## 6. What Xynthex could reuse as is

- Closed-form pricing and Greeks per option: BS, Black-76 (options on the dated futures),
  binomial/BAW for American style, with second-order Greeks (vanna, vomma, charm, color) for
  hedger agents.
- The IV solver (`OptionPricing::calculate_implied_volatility`) for marking quotes back to IV.
- `OptionChain` / `OptionSeries` as the data model of 7-8 expiries on one underlying, and
  `generator_optionchain` / `generator_optionseries` for synthetic initial books.
- `Simulator` and `WalkType` (GBM, jump diffusion, Heston, GARCH, OU, telegraph) with seeds,
  as the fundamental price driver on the deterministic clock.
- `Leg` / `FuturePosition` / `PerpetualPosition` for per-leg P&L, funding payments, leverage and
  liquidation price; `SPANMargin` only as a single-position scenario margin (no netting).
- `LegGreeks` (`greeks/legs.rs:46`) to aggregate delta, gamma, theta, vega and rho across spot,
  futures, perp and option legs for hedger agents and risk views.
- `Curve` / `Surface` interpolation (linear, bilinear, cubic, spline) for smile lookups.
- Chain exposures (`gamma_exposure` etc.) and `PnLMetrics` for dashboards in the new frontend.

## 7. Gaps for Xynthex

- No volatility surface object: no smile per expiry plus interpolation in time; `iv_surface`
  only rescales one chain by `sqrt(T/365)`.
- No SVI, SSVI or SABR; no calibration routine.
- No static arbitrage checks (butterfly, calendar, Durrleman condition); `RNDAnalysis` drops negative
  densities silently instead of flagging them.
- No ATM or forward variance term structure; synthetic series reuse one IV, skew and smile for every
  expiry (`series/model.rs:180-207`).
- IV solver inverts Black-Scholes only (no American IV); Black-76 IV needs the `dividend_yield = r`
  workaround, which fails for negative rates.
- `OptionData` keeps one IV per strike shared by call and put (`optiondata.rs:75`), so put-call
  IV asymmetry and separate bid/ask IV are not modelled.
- No fair forward or futures pricing from spot plus carry; `basis` only reports F minus S.
- No perpetual funding model (premium index, mark/index price, clamp); funding rate is an input.
- `dividend_yield` is `Positive` (`option.rs:231`), so a negative yield `q` cannot be passed outside
  the GK `foreign_rate` path. With `F = S * exp((r - q) * T)`, a futures or perp basis below spot
  means `r - q < 0`, which `q > r` already covers when `r >= 0`; the constraint bites only when the
  implied `q` itself is negative (for example `F` above `S * exp(r * T)`) or when Black-76 IV is
  taken via `dividend_yield = r` with `r < 0`.
- No portfolio margin: `SPANMargin` is single position with no netting even between option legs, and
  nothing nets spot, futures, perp and option hedges.
- Not all arithmetic is `Decimal`. The API is mostly `Decimal`/`Positive`, but kernels use `f64`:
  `big_n` converts `Decimal` to `f64`, calls `statrs::Normal::cdf` and converts back
  (`crates/optionstratlib-pricing/src/kernels.rs:385-420`), and the IV solver uses `f64` both for its
  seed (`pricing/iv_solver.rs:148-156`) and for the Newton vega slope, with `f64` `exp` and `sqrt`
  (`iv_solver.rs:189-203`), so the whole IV iteration is affected. Bit-exact cross-architecture determinism of pricing, Greeks and
  IV is therefore unverified; `Decimal` at the API is not enough on its own. Requirement for Xynthex
  M1: pin the OptionStratLib and `statrs` versions and add a cross-architecture golden test for
  every pricing path the deterministic clock relies on.
- Throughput for many agents per tick is unmeasured here.
- No order book, matching, quoting or agent abstractions (those live in OrderBook-rs,
  Option-Chain-OrderBook, market-maker-rs).

## 8. Suggested upstream issues

1. "Add a VolatilitySurface type over expiries with total-variance interpolation in time":
   current `iv_surface` scales one chain by sqrt(T) and cannot hold 7-8 real expiries.
2. "Add SVI and SSVI smile parametrisations with calibration to an OptionChain": Xynthex needs
   a smooth, parametric smile per expiry for quoting and agent fair value.
3. "Add SABR (Hagan) implied vol for options on futures": natural pair for Black-76 on the
   dated futures.
4. "Add static arbitrage checks for smiles and surfaces (butterfly, calendar, Durrleman g(k))":
   needed to validate generated and calibrated surfaces before agents trade them. Include making
   `RNDAnalysis::calculate_rnd` report negative Breeden-Litzenberger densities instead of dropping
   them and renormalising (`analytics/rnd.rs:673-675`).
5. "Add a Black-76 implied volatility entry point (and American IV)": Black-76 IV is reachable via
   `dividend_yield = r` only for `r >= 0`; a direct entry point is a convenience and closes the
   negative-rate gap; American IV is missing because the residual is Black-Scholes.
6. "Add ATM and forward variance term structure": required for calendar spreads and term
   arbitrage agents.
7. "Add forward and futures fair value from spot, rate and carry": `FuturePosition::basis`
   reports F minus S but nothing computes F.
8. "Add a perpetual funding rate model (premium index, mark price, clamp)": funding is an input
   today; a lab needs it derived from the book.
9. "Allow signed dividend yield / carry on Options": `dividend_yield: Positive` blocks a negative
   implied `q` and the `dividend_yield = r` Black-76 route under negative rates.
10. "Separate call and put IV (and bid/ask IV) in OptionData": one IV per strike hides skew
    asymmetry market makers quote on.
11. "Portfolio margin across Leg types": `SPANMargin::calculate_margin` takes one `Position` and nets
    nothing, not even option legs, and per-leg margin does not net hedges across spot, futures, perps
    and options; overlaps with the new margin-rs crate.
12. "Document and test cross-architecture determinism of pricing, Greeks and IV": `big_n` goes
    through `f64` and `statrs`, and the IV seed and Newton vega use `f64` (`kernels.rs:385-420`,
    `iv_solver.rs:148-156,189-203`); a golden
    test on x86_64 and aarch64 would let deterministic simulators rely on it.
