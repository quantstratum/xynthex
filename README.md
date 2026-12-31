[![License](https://img.shields.io/badge/license-MIT-blue)](./LICENSE)
[![Release](https://img.shields.io/github/v/release/quantstratum/xynthex)](https://github.com/quantstratum/xynthex/releases)
[![Rust](https://img.shields.io/badge/rust-1.99%2B-orange.svg)](./rust-toolchain.toml)
[![Stars](https://img.shields.io/github/stars/quantstratum/xynthex.svg)](https://github.com/quantstratum/xynthex/stargazers)
[![Issues](https://img.shields.io/github/issues/quantstratum/xynthex.svg)](https://github.com/quantstratum/xynthex/issues)
[![PRs](https://img.shields.io/github/issues-pr/quantstratum/xynthex.svg)](https://github.com/quantstratum/xynthex/pulls)
[![Live Demo](https://img.shields.io/badge/live-xynthex.quantstratum.com-brightgreen)](https://xynthex.quantstratum.com)
[![Documentation](https://img.shields.io/badge/docs-docs.rs%2Fxynthex-blue)](https://docs.rs/xynthex)

# Xynthex

A deterministic, multi-instrument exchange simulator and live trading laboratory written in pure Rust (`#![forbid(unsafe_code)]`) for market making, cross-product arbitrage, risk research, and reinforcement learning.

Xynthex runs a complete single-underlying derivatives and spot venue on one deterministic clock—delivering **bit-for-bit replay parity across `x86_64` Linux and `aarch64` macOS**—while exposing production-grade **REST, WebSocket, FIX 4.4, and SBE** gateways, a real-time **React trading terminal**, a **Python/Rust lockstep RL environment**, and self-service **public accounts** with unified Ed25519 API keys.

## Key Features

- **Unified Multi-Instrument Venue (647+ Order Books on One Underlying)**:
  - **1 Spot** order book (`XYZ/USDC`)
  - **4–5 Dated Futures** with automatic expiry and settlement
  - **1 Perpetual Swap** with periodic funding rate calculation and cash flows
  - **7–8 European Option Chains** across expiries and strikes, with real-time Black-76 marks and portfolio Greeks
- **Deterministic Core, Margin & Liquidation Engine**:
  - Zero wall clocks, zero threads, zero `HashMap` iteration, and zero `f64` arithmetic in core crates (`xynthex-types`, `xynthex-core`, `xynthex-tape`).
  - Checked integer arithmetic (`overflow-checks = true` in release) with zero-sum double-entry ledger accounting, checkpoint/restore, and full tape recording (`inputs.xt`) for exact `replay` and `resim`.
  - Powered by audited QuantStratum ecosystem crates: `orderbook-rs`, `option-chain-orderbook`, `ordstate-core`, `risk-rs`, `liquidation-rs`, and `market-maker-rs`.
  - Worst-case per-side initial margin rule (`xynthex-m2/4`: no credit for a resting order's limit, risk-increasing orders of a stressed account cancelled, no reducing order at a loss the account cannot pay) and deterministic liquidation + auto-deleveraging (ADL) waterfall.
- **Four Institutional & Retail Trading Gateways**:
  - **REST & WebSocket** (`/api/v1/*`, `/ws`) for real-time L2 book snapshots/deltas, trades, candles, reference data, order entry, and account state.
  - **FIX 4.4** (`xynthex-fix`) with dynamic `SenderCompID` validation: a signed token logs on only as `ACC<account_id>` (a Logout names the expected value otherwise).
  - **SBE Order Entry / FIXP** (`xynthex-sbe`) for low-latency binary order management.
  - **SBE Market Data** (`xynthex-sbe`) for binary market-data feeds.
  - Edge rate limits per account and per client address on order entry (every protocol) and REST, with HTTP 429, FIX and WS/SBE `RateLimited` rejects (ADR 0020; on in the Docker stack, off in a bare `serve` config).
- **Public Accounts & Unified Ed25519 Authentication (`xynthex-auth`)**:
  - Sign in with **Google OIDC (PKCE)** or create a **temporary guest account** (automatically deleted on logout or after 24 hours of inactivity) with strictly monotonic, never-reused `AccountId`s.
  - Issue and revoke **unified Ed25519 API keys** that authenticate simultaneously across REST, WebSocket, FIX 4.4, SBE-OE, and SBE-MD.
  - Switch between **Retail** and **Market Maker** profiles, and deposit additional `USDC` / `XYZ` into the live market (`AccountAdjust`).
- **Admin panel** at `/admin`, with accounts of its own: administrators and an audit log (ADR 0033).
- **Real-Time Web Trading Terminal (`frontend/`)**:
  - React + TypeScript (`strict`) SPA featuring live order books, depth and candlestick charts, full options chain matrix, order ticket with margin preview, open orders/triggers, portfolio & PnL history, and an Account & API Keys modal.
- **Lockstep Reinforcement Learning & Reproducible Registry**:
  - Native Rust (`xynthex-rl`) and Python (`xynthex-rl-py`) lockstep environments for training and evaluating market-making agents.
  - Content-addressed `registry/` storing sealed runs, training records, and benchmarks verified by `xynthex registry verify` and `reproduce`.

## Architecture

```mermaid
flowchart LR
    Clients["Browsers / Trading Bots\n(REST, WS, FIX 4.4, SBE)"] --> TLS["TLS Edge Proxy"]
    TLS -->|":443 HTTPS"| Web["web\n(nginx + React SPA)"]
    Web -->|"/auth/*"| Auth["xynthex-auth\n(Google OIDC, 24h Guests,\nEd25519 API Keys, SQLite WAL)"]
    Auth -.->|"Internal Admin API\n(AccountOpen, AccountAdjust, Revoke)"| Serve
    TLS -->|":8444 HTTPS / WSS"| Serve["xynthex serve\n(Deterministic Core + Agents +\nWS/REST, FIX, SBE-OE, SBE-MD)"]
    TLS -->|":9878 TLS TCP"| Serve
    TLS -->|":9879 TLS TCP"| Serve
    TLS -->|":9880 TLS TCP"| Serve
```

## Workspace Crates

| Crate | Role | Unsafe Policy | Published |
|---|---|---|---|
| `xynthex-types` | Core units (`Ticks`, `Lots`, `CashQ`, `BaseQ`), wide exact math, and `xenc` encoding | `#![forbid(unsafe_code)]` | crates.io |
| `xynthex-kernels` | Deterministic PRNG, price/vol kernels, and numerical primitives | `#![forbid(unsafe_code)]` | crates.io |
| `xynthex-tape` | Content-addressed binary event tape (`inputs.xt`) and hashing | `#![forbid(unsafe_code)]` | crates.io |
| `xynthex-core` | Deterministic matching venue, ledger, margin (`m2/4`), liquidation/ADL, checkpoints | `#![forbid(unsafe_code)]` | crates.io |
| `xynthex-driver` | Event scheduler, wall-clock pacing, bounded ingress, and market-data feeds | `#![forbid(unsafe_code)]` | crates.io |
| `xynthex-agents` | Internal market makers, delta hedgers, arbitrageurs, noise/informed traders | `#![forbid(unsafe_code)]` | crates.io |
| `xynthex-gateway` | Unified Ed25519 & static auth, live revocations, registry, rate limiting, candles | `#![forbid(unsafe_code)]` | crates.io |
| `xynthex-history` | Persistent SQLite OHLCV candle and run history store | `#![forbid(unsafe_code)]` | crates.io |
| `xynthex-ws` | WebSocket and REST gateway edge (`/ws`, `/api/v1/*`, operator admin routes) | `#![forbid(unsafe_code)]` | crates.io |
| `xynthex-fix` | FIX 4.4 order-entry gateway edge with dynamic `SenderCompID` support | `#![forbid(unsafe_code)]` | crates.io |
| `xynthex-sbe` | SBE Order Entry (FIXP) and SBE Market Data binary edges | `#![forbid(unsafe_code)]` | crates.io |
| `xynthex-metrics` | Market-making, liquidity, and risk metrics | `#![forbid(unsafe_code)]` | crates.io |
| `xynthex-scenarios` | Library scenarios, continuous market presets, and `xynthex serve` runtime | `#![forbid(unsafe_code)]` | crates.io |
| `xynthex-registry` | Content-addressed run/training/benchmark registry (`verify` & `reproduce`) | `#![forbid(unsafe_code)]` | crates.io |
| `xynthex-rl` | Lockstep reinforcement learning environment and baseline policies | `#![forbid(unsafe_code)]` | crates.io |
| `xynthex-bench` | Paired statistical benchmark evaluator | `#![forbid(unsafe_code)]` | crates.io |
| `xynthex-cli` | `xynthex` CLI (`record`, `replay`, `resim`, `verify`, `serve`, `registry`) | `#![forbid(unsafe_code)]` | crates.io |
| `xynthex-auth` | Public account service (Google OIDC, 24h guests, API keys, deposits, admin panel) | `#![forbid(unsafe_code)]` | Docker |
| `xynthex-rl-py` | Python bindings (`maturin` / PyO3) for the lockstep RL environment | `#![forbid(unsafe_code)]` | PyPI |
| `xynthex-fix-client` | Internal FIX 4.4 integration test client | `#![forbid(unsafe_code)]` | — |
| `xynthex-sbe-client` | Internal SBE integration test client | `#![forbid(unsafe_code)]` | — |

## Live Public Instance

A public instance is hosted at **[https://xynthex.quantstratum.com](https://xynthex.quantstratum.com)**:

| Protocol | Endpoint | Auth |
|---|---|---|
| Web Terminal & Account UI | `https://xynthex.quantstratum.com` | Google OAuth or 24h Guest |
| REST API (TLS) | `https://xynthex.quantstratum.com:8444/api/v1/*` | `Authorization: Bearer <api_key>` |
| WebSocket (TLS) | `wss://xynthex.quantstratum.com:8444/ws` | `hello.token = <api_key>` |
| FIX 4.4 Order Entry (TLS) | `xynthex.quantstratum.com:9878` | `SenderCompID=ACC<id>`, `Password(554)=<api_key>` |
| SBE Order Entry / FIXP (TLS) | `xynthex.quantstratum.com:9879` | Logon credential = `<api_key>` |
| SBE Market Data (TLS) | `xynthex.quantstratum.com:9880` | MdLogon credential = `<api_key>` |

## Installation

Supported platforms: `x86_64` Linux and `aarch64` macOS (Rust toolchain pinned in [`rust-toolchain.toml`](./rust-toolchain.toml)).

```sh
# Install the Rust CLI
cargo install xynthex-cli --locked

# Install the Python RL environment
pip install xynthex-rl-py
```

## Quick Start

### 1. Record, Replay, and Re-Simulate a Scenario

```sh
mkdir -p runs
xynthex record scenario jump-crash runs/jump-crash
xynthex replay runs/jump-crash
xynthex resim runs/jump-crash
```

Verify the full content-addressed registry from a repository checkout:

```sh
xynthex registry verify --gate
```

### 2. Run the Full Container Stack Locally

A portable Docker Compose definition (`serve`, `auth`, and `web`) is provided in [`Docker/docker-compose.yml`](./Docker/docker-compose.yml), together with a TLS stream proxy template in [`Docker/nginx-tls-streams.conf.template`](./Docker/nginx-tls-streams.conf.template). See [`docs/deploy.md`](./docs/deploy.md) for environment variables, ports, and secrets.

## Benchmark: A Negative Result

The reference trained RL policy does not beat the best baseline of the roster (`none` included) under the declared paired statistical rule (`d = T - B >= 2 * nu`, [`docs/design/bench.md`](./docs/design/bench.md) section 6) on any of the five scenarios (**0 of 5 rows beat the baseline**). Benchmark record `b6b044d53a8bff0a02487962b7971af6be4e9406d21db6fff8d48be932565c0d` (`m_bench = 2`, `n = 20`; means truncated to 6 decimals):

| Scenario | `T` | Best Baseline | `d = T - B` | Margin | Paired | Beats |
|---|---|---|---|---|---|---|
| `jump-crash` | `102.643758` | `mm-depth: 73.315889` | `29.327868` | `26.465540` | fails | no |
| `vol-spike` | `-0.054346` | `none: 0` | `-0.054346` | `1.270366` | fails | no |
| `funding-squeeze` | `-0.018139` | `none: 0` | `-0.018139` | `0.147604` | fails | no |
| `expiry-pinning` | `-0.686018` | `none: 0` | `-0.686018` | `4.536056` | fails | no |
| `liquidity-withdrawal` | `-0.078737` | `mm-grid: 0.002281` | `-0.081019` | `0.167022` | fails | no |

Full details and reproduction instructions are in [`docs/user/benchmark.md`](./docs/user/benchmark.md).

## Repository Layout

```text
xynthex/
├── crates/               # 21-crate Cargo workspace (core, gateways, auth, RL, CLI)
├── frontend/             # React + TypeScript strict web trading terminal
├── Docker/               # Dockerfiles (serve, auth, web), nginx & Compose templates
├── registry/             # Content-addressed golden runs, training & benchmark records
├── bench/                # Standalone BENCH-1 harness
├── docs/
│   ├── user/             # Quick start, scenarios, registry, Python RL, benchmark
│   ├── design/           # Exchange, gateway, auth, and checkpoint architecture
│   ├── adr/              # Architecture Decision Records
│   ├── plan/             # Vision, scope, and milestones
│   └── research/         # Research lines and paper drafts
├── scripts/              # Determinism, hygiene, packaging, and release gates
└── CHANGELOG.md          # Release history
```

## Building & Verification

```sh
make pre-push
```

`make pre-push` runs formatting, `clippy -D warnings` with determinism bans, workspace tests, rustdoc, the `f64` / float-literal / wrapping gates, and all gate self-tests. CI enforces `make ci`, `make gate`, and `make frontend-ci` across both `x86_64` Linux and `aarch64` macOS (see [`docs/ci.md`](./docs/ci.md)).

## Documentation

- [User Guide & Quick Start](./docs/user/quick-start.md)
- [Library Scenarios](./docs/user/scenarios.md)
- [Content-Addressed Registry](./docs/user/registry.md)
- [Python RL Environment](./docs/user/rl-python.md)
- [Benchmark Protocol](./docs/user/benchmark.md)
- [Deployment & TLS Configuration](./docs/deploy.md)
- [Public Accounts & Unified Auth Design](./docs/design/public-accounts.md)
- [Changelog](./CHANGELOG.md)

## License

MIT; see [LICENSE](./LICENSE). Exception: [`crates/xynthex-fix/dict/`](./crates/xynthex-fix/dict/LICENSE) is derived from FIX Orchestra and licensed under Apache-2.0.

## Contact Information

- **Author:** Joaquín Béjar García
- **Email:** joaquin.bejar@quantstratum.com
- **Telegram:** `@joaquin_bejar`
- **Repository:** https://github.com/quantstratum/xynthex
- **Documentation:** https://docs.rs/xynthex
- **Web:** https://quantstratum.com
