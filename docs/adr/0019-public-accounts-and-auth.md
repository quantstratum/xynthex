# ADR 0019: public accounts, unified authentication, deposits, and admin bot configuration

Status: accepted (2026-12-12).

## Context

Xynthex today runs as a Swarm stack (`Docker/docker-compose.yml`, `docs/deploy.md`) behind a static secret model designed for an internal lab, while **XM9** transitions the venue into a single continuous market:

- **XM9 continuous-market foundation.** `XM9-M1a` (soft continuity across runs) and `XM9-M1b` (`crates/xynthex-history` persistent candle/history store) are live; `XM9-M2` (core checkpointing of class-A venue state) and `XM9-M4` (the `continuous` preset, roll-aware agents, and class-0 `AccountAdjust`) are in flight ahead of segment-chained verification (`M3`) and live continuous worlds (`M5`–`M8`).
- **Fixed external accounts at `t_0`.** Today `ExternalAccount` entries are declared in `RFullConfig::external` (`crates/xynthex-core/src/sessions.rs`), bounded by `MAX_EXTERNAL_ACCOUNTS = 1_024`, sorted by `AccountId`, and recorded in the run manifest. In a continuous market, an `AccountId` **must never be reused** for another person, because reusing an ID would inherit prior ledger balances, positions, and trade history.
- **Static Swarm credentials.** `Docker/serve-entrypoint.sh` reads one static operator token and a fixed `<account> <token>` list (`100..999`) from Swarm secret files at startup. Both `Credentials` (`crates/xynthex-gateway/src/auth.rs`) and `Tokens` (`crates/xynthex-ws/src/config.rs`) are immutable for the duration of a run.
- **Zero outbound connections from `serve`.** By design (`crates/xynthex-scenarios/src/serve.rs`), the simulator accepts inbound connections only and makes no outbound network calls, so third-party OAuth/OIDC verification and user databases cannot live inside `serve`.
- **Plaintext transport.** `docs/deploy.md` documents all published ports (web, WS/REST, FIX, SBE) as plaintext TCP/HTTP, which is unsafe on the public internet and incompatible with Google OAuth redirects and browser security requirements.
- **Mid-run adjustments already started in XM9-M4.** `XM9-M4` introduces `VenueInput::AccountAdjust` (`AccountAdjust { account, cash: i128, base: i128 }`) backed by `LedgerInput::Adjust` against `LedgerAccount::External`, giving the core a deterministic, tape-recorded, replay-verified balance adjustment path.
- **Fixed scenario bot counts.** `parse_config` (`crates/xynthex-scenarios/src/serve.rs`) reads only `preset`, `seed`, and `length` for the scenario, leaving `noise_traders`, `options_mms`, `ladder`, and `feedback` fixed to the preset defaults.

To open a public deployment to external users with self-service accounts, multi-protocol API access, mid-run fund top-ups, and configurable background liquidity, these pieces must fit cleanly into the XM9 continuous-market architecture without breaking core determinism, cross-architecture replay (`make ci` / `make gate`), or repository hygiene (`scripts/private-refs-gate.sh`).

## Decision

### 1. New workspace crate `crates/xynthex-auth` with PostgreSQL persistence

Add a new workspace crate `crates/xynthex-auth` implementing an independent HTTP/JSON service (Rust, `axum`, `tokio`, `sqlx` + PostgreSQL per `rules/global_rules.md` Part I sections 7 and 10) deployed as an `auth` service alongside `serve` and `web`.

- `xynthex-auth` sits outside the deterministic core and is never imported by `xynthex-types`, `xynthex-core`, `xynthex-tape`, `xynthex-agents`, `xynthex-kernels`, `xynthex-driver`, `xynthex-metrics`, or `xynthex-rl`.
- `serve` retains its zero-outbound-connection invariant; all external Google OIDC calls and PostgreSQL I/O stay inside `auth`.

### 2. Two account types: Google OIDC and temporary guest accounts

Support two self-service onboarding paths in `xynthex-auth`:

- **Google OIDC accounts:** Authenticated via Google OpenID Connect (Authorization Code + PKCE). Users keep a persistent identity, `AccountId`, API keys, account profile, and preferred starting endowment.
- **Temporary (guest) accounts:** Created on demand without registration. Temporary accounts are deleted and have all active credentials and sessions revoked immediately upon explicit logout or automatically after 24 hours of inactivity.

### 3. Dynamic `AccountOpen` with monotonic, never-reused `AccountId`s

Replace fixed `t_0` slot recycling with monotonic, globally unique account IDs admitted into the running core:

- **Never reuse an `AccountId`:** `xynthex-auth` allocates each new Google or guest user a strictly monotonic `AccountId` from a PostgreSQL sequence in a wide range above legacy/internal accounts (e.g., `100_000..u32::MAX - 1`, leaving `100..999` for static/legacy/bot accounts and `RESERVED_ACCOUNT = u32::MAX` untouched).
- **Deterministic core input `VenueInput::AccountOpen`:** Add a class-0 core input `VenueInput::AccountOpen(AccountOpen)` (`account`, `cash`, `base`, `inbound_latency_ns`, `max_sessions`, `cancel_on_disconnect`, `feed`) recorded on the tape and persisted in core checkpoints (`Venue::accounts` becomes dynamic checkpointed class-A state under `XM9-M2`).
- **Dormancy on guest deletion:** When a temporary guest logs out or expires after 24 hours, `xynthex-auth` revokes all its credentials, instructs `serve` to close its active order sessions (cancelling resting orders), and deletes the user, web-session, and API-key rows from PostgreSQL. The `AccountId` remains dormant in the core ledger and is never reassigned to another user.
- **Sequencing:** `AccountOpen` lands after `XM9-M2` (core checkpoint) and `XM9-M4` (`AccountAdjust`) merge so core and checkpoint changes do not conflict in parallel branches.

### 4. Unified Ed25519 credentials across REST, WS, FIX, and SBE

Replace static-only token checking in production with locally verifiable asymmetric tokens signed by `xynthex-auth`:

- `xynthex-auth` holds an Ed25519 signing keypair and publishes the public key to `serve` (via shared config / environment at startup).
- **One API key authenticates all four protocols:** Users create and manage personal API keys in the web Account section. A single API token authenticates REST (`Authorization: Bearer`), WebSocket (`hello.token`), FIX 4.4 (`Password (554)` paired with dynamic `SenderCompID`), and SBE Order Entry / Market Data (`Logon` / `MdLogon`).
- **Dynamic FIX `SenderCompID` validation:** Because new accounts enter dynamically via `AccountOpen`, the FIX edge validates `SenderCompID` (`ACC<account>`, or `ACC<account>-2` for `market_maker` accounts) dynamically against the signed token's `account_id` and profile instead of requiring every future account in a static `FixConfig::comp_ids` map at startup.
- **Browser sessions vs. gateway tokens:** Browser authentication against `/auth/*` uses `HttpOnly; Secure; SameSite=Lax` session cookies. The frontend exchanges that session for a short-lived Ed25519 gateway token held strictly in memory (preserving ADR 0015 decision 11: never `localStorage`).
- **Revocation:** `xynthex-gateway` maintains an in-memory revocation set updated by an operator-authenticated internal endpoint on `serve` (and closes active sessions for revoked tokens/logouts). Existing static-token authentication (`Credentials` / `Tokens`) remains intact for local development, `xynthex` CLI flows, and tests.

### 5. Dedicated env-configured TLS ports (no hardcoded hosts or ports)

Separate the public web origin from the trading gateway ports and terminate TLS on every public endpoint:

- **Web UI + `/auth/*`:** Served on `:443` (HTTPS) via the TLS reverse proxy and `web` (nginx).
- **REST + WS gateway:** Exposed on a dedicated TLS port (`XYNTHEX_API_TLS_PORT`, default `8444`), separate from `:443`, proxied to `serve:8080`. `Docker/nginx-security-headers.conf` (`Content-Security-Policy` `connect-src`) and gateway CORS configuration allow the configured public web origin and dedicated API/WS origin.
- **FIX, SBE Order Entry, SBE Market Data:** Exposed on dedicated env-configured ports (`XYNTHEX_FIX_TLS_PORT` default `9878`, `XYNTHEX_SBE_OE_TLS_PORT` default `9879`, `XYNTHEX_SBE_MD_TLS_PORT` default `9880`) behind TLS TCP termination forwarding to `serve`'s plaintext listeners (`9878`, `9879`, `9880`).
- All public hostnames (`XYNTHEX_PUBLIC_URL`, `XYNTHEX_API_ORIGIN`) and port bindings live strictly in deployment/stack environment variables; no private hostnames, domains, or secrets appear in tracked files (`scripts/private-refs-gate.sh`).

### 6. Mid-run deposits reuse `XM9-M4` `VenueInput::AccountAdjust`

Allow users to add USDC or XYZ funds during a live run or continuous segment from the web Account section without duplicating core accounting logic:

- Reuse the class-0 deterministic `VenueInput::AccountAdjust(AccountAdjust { account, cash, base })` introduced in `XM9-M4`, which applies `LedgerInput::Adjust` against `LedgerAccount::External`, emits `CoreOutput::Posting` plus `VenueOutput::AccountAdjusted` / `VenueOutput::AccountAdjustRejected`, and marks ledger positions/balances consistently for incremental valuation and replay.
- For user-initiated "Add Funds" requests, `xynthex-auth` enforces positive deposit deltas, optional per-user limits, and cumulative bounds within `MAX_EXTERNAL_ENDOWMENT` (`crates/xynthex-core/src/sessions.rs`), and forwards the request to an operator-authenticated REST endpoint on `serve`.

### 7. Account profiles (`retail` vs. `market_maker`)

Every external user account can trade aggressively or place passive resting quotes, and may select an operational profile in Account settings:

- **`retail`:** `max_sessions = 1` (single active order-entry session across WS/FIX/SBE, standard `ACC<account>` FIX CompID).
- **`market_maker`:** `max_sessions >= 2` (for example `2`, with declared FIX CompIDs `ACC<account>` and `ACC<account>-2`) so a user can run an automated FIX/SBE quoting bot concurrently with an interactive web monitoring/order session.
- Switching profiles updates the stored user preference in `xynthex-auth`; `AccountOpen` carries the initial `max_sessions`, and a class-0 `AccountLimitsUpdate` (or next-open / session-policy update) keeps existing accounts aligned if changed mid-world.

### 8. Minimum liquidity bots and Admin configuration

Guarantee active two-sided liquidity and price movement at all times while letting authorized administrators tune bot populations:

- Baseline in-process `R-FULL` / `continuous` agents (linear market makers, options market makers, Poisson noise traders / takers, parity arbitrageur, and optional ADR 0017 `Feedback::LinearImpact`) remain enabled as a non-zero floor. Public `serve` / `continuous` deployments default to margin rule `MarginRule::M2V4` (`xynthex-m2/4`; `MarginRule::M2V3` until 1.2.25). Amendment (QA N25): until 1.2.22 `serve::parse_config` did not apply this default, so live runs were admitted under the preset's `xynthex-m2/1`; `parse_config` now defaults to `xynthex-m2/3`, accepts `m2_v2`, and refuses `m2` (economics.md section 11.2). Amendment (QA N32): the default is now `MarginRule::M2V4` (`xynthex-m2/4`: a risk-reducing order at a loss the account cannot pay is refused or clipped); `m2_v3` and `m2_v2` may be named.
- Expose scenario bot knobs (`noise_traders`, `options_mms`, `ladder`, `arbitrageur`, `feedback`, and optional linear maker scaling) in `serve::parse_config` (`crates/xynthex-scenarios/src/serve.rs`) and `Docker/serve-entrypoint.sh`.
- Superseded by ADR 0033: administrators have accounts of their own, and nothing read this configuration. As first decided: store the active bot configuration in `xynthex-auth` (`admin_config`), editable only by Google accounts matching `XYNTHEX_ADMIN_EMAILS`. `serve-entrypoint.sh` reads the configuration before each run/world start; admins can either save changes for the next run/restart or trigger an immediate operator `stop` to apply them cleanly.
- Optional future extension: an external `bot-fleet` service connecting over SBE on a reserved `AccountId` range (`900..999`) if hot mid-run scaling without restarting is required later.

### 9. Pluggable rate limiting (`Disabled` by default)

For the gateway this section is replaced by ADR 0020 (edge rate limits):
one limiter for every protocol, on in the public stack.

Wire a configurable `RateLimitPolicy` (`Disabled` by default, or `TokenBucket` per account / per IP) into both `xynthex-auth` and `xynthex-gateway` (shared by REST, WS, FIX, and SBE):

- At launch, rate limiting defaults to `Disabled` (zero-cost bypass) so users and bots can exercise full throughput.
- Enabling or tuning limits in future production runs requires only configuration changes (env vars / admin config), with clean protocol-specific rejections (`HTTP 429`, WS/SBE `RateLimited`, FIX reject) already mapped.

## Consequences

- **Determinism and continuous-world alignment:** Every account creation (`AccountOpen`), balance top-up (`AccountAdjust`), and bot parameter enters the core deterministically via `inputs.xt` and checkpoint state (`XM9-M2`). `xynthex replay`, `xynthex resim`, and `xynthex verify` continue to produce bit-identical hashes across `x86_64` Linux and `aarch64` macOS.
- **No external dependencies in the core:** `xynthex-core`, `xynthex-types`, `xynthex-tape`, and `xynthex-agents` gain zero network, async, or `f64` surface.
- **Dependency ordering:** `XM9-M2` (core checkpoint review fixes) and `XM9-M4` (`AccountAdjust` + `continuous` preset) must land before `AccountOpen` touches `xynthex-core`, and `AccountOpen` requires a core checkpoint schema bump/migration in `checkpoint/mod.rs` so `Venue::accounts` serializes as dynamic class-A state.
- **Approved dependency & deployment choices:** Adding Ed25519 verification (`ed25519-dalek`), `sqlx` (PostgreSQL), and OIDC/HTTP client dependencies to `crates/xynthex-auth` / workspace follows `make released-deps` (`X.Y` crates.io releases only) and keeps private deployment credentials, hosts, and orchestrator config outside the public repository.
- **Operational prerequisites:** Production deployment requires a TLS terminator for `:443` and dedicated TCP TLS ports (`8444`, `9878`, `9879`, `9880` defaults), a PostgreSQL instance on the private container network, `.sqlx/` offline query metadata committed in git, and DNS configured without HTTP-only proxying on the FIX/SBE and custom API ports.
