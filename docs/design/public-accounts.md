# Public accounts, unified authentication, deposits, and admin bot control

Status: accepted (companion design to ADR 0019).

Inputs:

- ADR 0015 (`docs/adr/0015-frontend-stack-and-location.md`): frontend location, `sessionStorage` boundary, no `localStorage`.
- ADR 0017 (`docs/adr/0017-live-fundamental.md`): `Feedback::LinearImpact` for taker flow price impact.
- ADR 0019 (`docs/adr/0019-public-accounts-and-auth.md`): architectural decisions.
- XM9 continuous market (`XM9-M1b` `crates/xynthex-history`, `XM9-M2` core checkpointing, `XM9-M4` `AccountAdjust` and `continuous` preset).
- `crates/xynthex-core/src/sessions.rs`: `ExternalAccount`, `MAX_EXTERNAL_ACCOUNTS`, `MAX_EXTERNAL_ENDOWMENT`, `RESERVED_ACCOUNT`.
- `crates/xynthex-core/src/ledger/mod.rs`: `LedgerInput::Endowment` / `LedgerInput::Adjust` zero-sum accounting.
- `crates/xynthex-gateway/src/auth.rs`: `Credentials`, `Authenticated`, `AccountProof`.
- `crates/xynthex-ws/src/server.rs`, `crates/xynthex-fix/src/edge.rs`, `crates/xynthex-sbe/src/server.rs`: edge servers and routing.
- `crates/xynthex-scenarios/src/serve.rs`, `crates/xynthex-scenarios/src/rfull.rs`: `ServeConfig`, `parse_config`, `RFullConfig`.
- `Docker/docker-compose.yml`, `Docker/serve-entrypoint.sh`, `Docker/nginx.conf.template`, `Docker/nginx-security-headers.conf`, `docs/deploy.md`.

---

## 1. Goals, non-goals, and invariants preserved

### Goals

1. Allow any public user to sign in with Google OIDC or spin up an ephemeral temporary account (deleted on logout or after 24 hours of inactivity).
2. Issue unified personal API keys from the web Account page that work across **REST, WebSocket, FIX 4.4, and SBE** (Order Entry and Market Data).
3. Support both **Retail** and **Market Maker** operational profiles (passive quoting, aggressive trading, concurrent multi-session access for market makers).
4. Allow users to add funds (`USDC` / `XYZ`) to their account during a live run or continuous segment via `AccountAdjust` and configure preferred starting balances.
5. Expose REST and WS on a dedicated TLS port separate from `:443`, and terminate TLS in front of FIX and SBE.
6. Guarantee a minimum active population of maker and taker bots while allowing allowlisted admins to scale maker/taker counts via configuration.
7. Wire pluggable rate limiting into `xynthex-auth` and `xynthex-gateway` (all four protocols), **disabled by default** so initial users experience full throughput.

### Non-goals (v1)

- Reassigning a previously used `AccountId` to a different user (explicitly forbidden in XM9 continuous markets).
- Multi-venue or multi-underlying accounts (ADR 0012).
- Mandatory rate enforcement at initial launch (disabled until explicitly configured).

### Invariants preserved

- **CORE determinism & cross-arch parity:** `xynthex-core`, `xynthex-types`, `xynthex-tape`, and `xynthex-agents` remain free of wall clocks, threads, async, `HashMap` iteration, and `std` `f64` transcendentals (`rules/global_rules.md` Part II).
- **Never reuse an `AccountId`:** Every new Google or temporary user receives a fresh monotonic `AccountId`; expired or logged-out guest accounts remain dormant in the core ledger and never belong to another user.
- **Zero-sum ledger & checkpoint compatibility:** `AccountOpen` and `AccountAdjust` transfer exact integer quanta against `LedgerAccount::External`, are recorded in `inputs.xt`, and serialize cleanly in core checkpoints (`XM9-M2`).
- **Zero outbound connections in `serve`:** `serve` (`crates/xynthex-scenarios/src/serve.rs`) never opens outbound TCP/HTTP connections; Google OIDC and PostgreSQL live exclusively in `xynthex-auth`.
- **Browser secret hygiene:** No `localStorage` usage (`ADR 0015` decision 11); web sessions use `HttpOnly; Secure; SameSite=Lax` cookies on `/auth/*`, and gateway tokens live in memory only.
- **Repository hygiene:** Zero private hostnames, emails, secrets, or tokens in tracked files (`scripts/private-refs-gate.sh`, `scripts/mr-refs-gate.sh`).

---

## 2. System topology and TLS port layout

Public traffic terminates TLS at the ingress / reverse proxy (`TLS Proxy`, e.g., Traefik or HAProxy + ACME). Internal container traffic remains on the isolated private container network, with all environment-specific hosts, proxy rules, and orchestrator secrets configured outside the public repository.

```mermaid
flowchart LR
    Client["Browser / Bots (REST, WS, FIX, SBE)"] --> Proxy["TLS Proxy (Public Endpoints)"]
    Proxy -->|":443 HTTPS"| Web["web (nginx + React SPA)"]
    Web -->|"/auth/*"| Auth["auth (crates/xynthex-auth)"]
    Auth -->|"sqlx"| Pg["PostgreSQL (Swarm)"]
    Auth -.->|"internal control / revocations"| Serve["serve (xynthex serve)"]
    Proxy -->|"XYNTHEX_API_TLS_PORT HTTPS/WSS"| Serve
    Proxy -->|"XYNTHEX_FIX_TLS_PORT TLS TCP"| Serve
    Proxy -->|"XYNTHEX_SBE_OE_TLS_PORT TLS TCP"| Serve
    Proxy -->|"XYNTHEX_SBE_MD_TLS_PORT TLS TCP"| Serve
```

### Env-configured public ports

Exact public port numbers are supplied per environment (staging vs. production) via stack environment variables so the same Compose definition and images deploy cleanly across clusters without port collisions:

| Variable | Protocol | Internal target | Notes |
|---|---|---|---|
| `XYNTHEX_PUBLIC_URL` | HTTPS (`:443`) | `web:8080` | Web SPA and `/auth/*`; Google OIDC redirect base |
| `XYNTHEX_API_TLS_PORT` | HTTPS / WSS | `serve:8080` | Dedicated TLS port for `/api/v1/*` and `/ws` (default `8444`) |
| `XYNTHEX_API_ORIGIN` | HTTPS origin URL | — | Injected into `web` CSP, `serve` CORS, and frontend runtime config |
| `XYNTHEX_FIX_TLS_PORT` | TLS over TCP | `serve:9878` | FIX 4.4 order entry (default `9878`) |
| `XYNTHEX_SBE_OE_TLS_PORT` | TLS over TCP | `serve:9879` | SBE order entry (default `9879`) |
| `XYNTHEX_SBE_MD_TLS_PORT` | TLS over TCP | `serve:9880` | SBE market data (default `9880`) |

### Browser cross-origin requirements (dedicated REST/WS port)

Because REST and WS live on `XYNTHEX_API_ORIGIN` (a different port from `XYNTHEX_PUBLIC_URL` on `:443`), browser requests and WebSocket handshakes are cross-origin:

1. **CSP (`Docker/nginx-security-headers.conf`):** Update `connect-src` from `'self' ws://$http_host wss://$http_host` to include the configured `XYNTHEX_API_ORIGIN` (both `https://` and `wss://` schemes), rendered at container startup via `envsubst` alongside `Docker/nginx.conf.template`.
2. **CORS (`crates/xynthex-ws/src/server.rs`):** Add configurable allowed origin (`XYNTHEX_CORS_ORIGIN` / `GatewayConfig::cors_origins`) returning `Access-Control-Allow-Origin`, `Access-Control-Allow-Methods: GET, POST, PUT, DELETE, OPTIONS` (PUT and DELETE for the order writes), and `Access-Control-Allow-Headers: Authorization, Content-Type` on `/api/v1/*`.
3. **DNS note:** Any CDN/proxy sitting in front of the trading hostname must allow raw TCP TLS on `XYNTHEX_FIX_TLS_PORT`, `XYNTHEX_SBE_OE_TLS_PORT`, `XYNTHEX_SBE_MD_TLS_PORT`, and custom HTTPS/WSS on `XYNTHEX_API_TLS_PORT` (DNS-only A/AAAA records rather than HTTP-only edge proxying).

---

## 3. `crates/xynthex-auth` service design

`xynthex-auth` is a new binary + library crate in the Cargo workspace (`rules/global_rules.md` Part I sections 7, 10, 11, 12). It owns user identity, temporary-account lifecycle, monotonic `AccountId` allocation, API keys, account-opening/deposit orchestration against `serve`, and admin bot configuration.

### 3.1 Monotonic `AccountId` allocation and dormant retirement

Every external user account receives a strictly monotonic `AccountId` from a PostgreSQL sequence (`account_id_seq`, starting at `100_000`, leaving `100..999` reserved for static/legacy/internal-bot accounts and `RESERVED_ACCOUNT = u32::MAX` untouched):

1. **Creation (Google or Guest):** `xynthex-auth` inserts the user row with `account_id = nextval('account_id_seq')` (validated `< u32::MAX`) and ensures the account exists in the live `serve` world by calling `POST /api/v1/admin/account/open` (which pushes `VenueInput::AccountOpen`).
2. **Idempotent admission across runs/segments:**
   - While XM9-M1a/b (run restarts every 20 min) is active prior to XM9-M5/M6, `serve` keeps every account `admin/account/open` queued in `<runs_dir>/accounts.json` (its opening balance plus the deposits `admin/account/adjust` queued since; an `admin/revoke` naming the account removes it) and declares those accounts as external accounts from the start of every later run, so a client that reconnects to the next run with the token it already holds finds its order session, account view and collateral views at once. An open asked for when the run is over is refused (409) and kept too, one asked for while `serve` holds for a verification is applied as the run starts, and one `serve` did not answer (it restarts between runs) is repeated by `xynthex-auth` for up to a minute (QA N86). A kept account the run cannot declare (an undeclared feed, the external account cap) is left out with a warning. `POST /auth/gateway-token` / API login still sends `admin/account/open` (idempotent: an account already known keeps its kept balance, and the core refuses the duplicate `AccountOpen`).
   - Once XM9-M5/M6 (checkpointed continuous world) is live, `AccountOpen` adds the account once and core checkpoints preserve it indefinitely across segment boundaries and restarts.
3. **Logout / Expiration of temporary accounts:**
   - When a guest logs out or exceeds 24 hours of inactivity, `xynthex-auth` immediately revokes all tokens/API keys for that user, instructs `serve` to close any active order sessions (`CloseReason::Operator` / cancel-on-disconnect), and deletes the `users`, `web_sessions`, and `api_keys` rows from PostgreSQL.
   - The `account_id` stays dormant in the core ledger (no further orders or sessions can authenticate for it) and is **never** issued to another user.

### 3.2 PostgreSQL schema (`sqlx` migrations)

Migrations live under `crates/xynthex-auth/migrations/` (immutable once committed, with `.sqlx/` offline metadata checked in for `cargo sqlx prepare`):

- **`account_id_seq`**: PostgreSQL `SEQUENCE` starting at `100000` (`MAXVALUE 4294967294`).
- **`users`**: `id UUID PK`, `account_id BIGINT UNIQUE NOT NULL DEFAULT nextval('account_id_seq')`, `kind TEXT ('google' | 'guest')`, `google_sub TEXT UNIQUE NULL`, `email TEXT NULL`, `display_name TEXT NULL`, `profile TEXT ('retail' | 'market_maker')`, `cancel_on_disconnect BOOLEAN`, `preferred_cash BIGINT`, `preferred_base BIGINT`, `is_admin BOOLEAN`, `last_seen_at TIMESTAMPTZ`, `expires_at TIMESTAMPTZ NULL`, `created_at TIMESTAMPTZ`.
- **`api_keys`**: `id UUID PK` (maps to token `jti`), `user_id UUID REFERENCES users(id) ON DELETE CASCADE`, `label TEXT`, `key_prefix TEXT`, `key_hash BYTEA`, `profile TEXT`, `revoked_at TIMESTAMPTZ NULL`, `last_used_at TIMESTAMPTZ NULL`, `created_at TIMESTAMPTZ`.
- **`web_sessions`**: `id UUID PK`, `user_id UUID REFERENCES users(id) ON DELETE CASCADE`, `session_hash BYTEA UNIQUE`, `expires_at TIMESTAMPTZ`, `created_at TIMESTAMPTZ`.
- **`admin_config`**: singleton row (`id INT PK DEFAULT 1`) storing `noise_traders`, `options_mms`, `ladder_levels`, `ladder_step`, `arbitrageur`, `feedback_mode`, `rate_limit_json`, `updated_by UUID`, `updated_at TIMESTAMPTZ`.
- **`audit_log`**: `id BIGSERIAL PK`, `actor_user_id UUID NULL`, `account_id BIGINT NULL`, `action TEXT`, `detail_json JSONB`, `created_at TIMESTAMPTZ` (records key creation/revocation, deposits, and admin config updates without logging secrets).

### 3.3 Google OIDC and temporary account reaper

- **Google OIDC:** Standard Authorization Code flow with PKCE (`code_verifier` + `state` + `nonce` stored in short-lived signed/DB OAuth state). The login also sets the state in a 10 minute `HttpOnly; Secure; SameSite=Lax` cookie, and the callback takes a state only with that cookie: a sign in ends in the browser that started it (QA P43). Redirect URI is `${XYNTHEX_PUBLIC_URL}/auth/google/callback`. On callback, `auth` verifies the ID token signature against Google JWKS, sets `is_admin = true` if the verified email matches `XYNTHEX_ADMIN_EMAILS`, creates or loads the `google` user row, ensures `AccountOpen` in `serve`, and sets an `HttpOnly; Secure; SameSite=Lax` session cookie.
- **Temporary (guest) accounts:** `POST /auth/guest` allocates a new monotonic `account_id`, opens it in `serve` with default starting balances, sets `expires_at = now() + 24h`, and sets the session cookie. Any authenticated `/auth/*` request or periodic heartbeat updates `last_seen_at` and slides `expires_at = now() + 24h`.
- **Reaper task:** A bounded background loop (every 60 s, using `tokio::time::interval` with `MissedTickBehavior::Skip`) selects expired guest users (`kind = 'guest' AND expires_at <= now()`), pushes revocations + session closes to `serve`, writes an `audit_log` entry, and deletes the user rows (`CASCADE` wipes their `web_sessions` and `api_keys`).
- **Explicit logout (`POST /auth/logout`):** Deletes the `web_session`. If `user.kind == 'guest'`, immediately revokes all active tokens/keys for that `account_id`, tells `serve` to close active sessions, and deletes the guest user.

### 3.4 HTTP API contract (`/auth/*`)

| Endpoint | Auth | Purpose |
|---|---|---|
| `GET /auth/google/login` | Public | Starts OIDC + PKCE redirect to Google |
| `GET /auth/google/callback` | Public | Completes OIDC, ensures `AccountOpen`, sets cookie, redirects to `/` |
| `POST /auth/guest` | Public | Creates temporary guest account (`24h` idle TTL), opens in `serve`, sets cookie |
| `POST /auth/logout` | Cookie | Ends session; for guests, deletes account and revokes keys/sessions |
| `GET /auth/me` | Cookie or account key | Returns user profile, `account_id`, `sender_comp_id`, `is_admin`, expiry |
| `POST /auth/gateway-token` | Cookie | Ensures account is open in current world/run; mints short-lived (e.g. 15 min) Ed25519 token |
| `GET /auth/api-keys` | Cookie or account key | Lists active API key metadata (`id`, `label`, `prefix`, `suffix`, `role`, `scopes`, `created_at`, `expires_at`) |
| `POST /auth/api-keys` | Cookie or account key | Creates an API key with `scopes` (default `["trade"]`); returns plaintext token **once** |
| `DELETE /auth/api-keys/{id}` | Cookie or account key | Revokes key (`jti`), pushes revocation to `serve`, which closes its open sessions; a key revoking itself needs `?allow_self=true` |
| `PATCH /auth/account` | Cookie or account key | Updates `profile` (`retail` / `market_maker`), `cancel_on_disconnect`, preferred balances |
| `POST /auth/deposit` | Cookie or account key | Validates limits and forwards `AccountAdjust` request to `serve` |
| `GET /auth/admin/config` | Admin | Reads current bot counts, run config, and rate-limiter settings |
| `PUT /auth/admin/config` | Admin | Updates `admin_config` (optionally triggers `serve` stop to apply on new run) |
| `POST /auth/admin/run/{speed,stop}` | Admin | Proxies operator run controls to `serve` using the operator secret |

#### API key scopes (issue #25, ADR 0021)

An API key carries `scopes`: `trade` (the trading APIs: REST, WS, FIX and
SBE) and `account` (the routes marked "account key" above, with
`Authorization: Bearer <api key>`). A key minted before scopes is trade
only, and so is every gateway token. A trade only key gets 403 on every
account route; a bearer that is not a live API key (bad signature, expired,
revoked, its guest deleted) gets 401; keyed calls are rate limited (429).
A key never mints a key with a scope it lacks or a later expiry than its
own: a `ttl_days` past it (or past 365 days, or a guest's end) mints the
shorter key and says so with `"capped": true` in the 201 answer (QA 93);
a key revokes itself only with `?allow_self=true` (else 409); every
change is in the audit log with `via` (`session` or `api_key:<id>`).

Request bodies are strict (QA 91, 92): an unknown field is refused with
400 `{"error": "invalid body: unknown field ..."}` naming it, as are a
wrong type and a body that is not JSON (415, same shape, without
`Content-Type: application/json`, and 413 over 2 MB), and a query that is not valid is 400
`{"error": "invalid query: ..."}` (QA P40); every `/auth` error is
`{"error": ...}`, never plain text. A field whose answer name is
camelCase is also accepted under that name (`cancelOnDisconnect`,
`ttlDays`, `applyNow`). An account only key on a trading route of
`serve` (`/api/v1`) is 403 `{"reason": "MissingScope"}`, apart from 401
`NotAuthorized` for a bearer that is not a live key.

```sh
# With an account key: a second, trade only key; a deposit; the list; a revoke; COD off.
curl -H "Authorization: Bearer $KEY" -H 'Content-Type: application/json' \
  -d '{"label":"bot-2","scopes":["trade"]}' https://<host>/auth/api-keys
curl -H "Authorization: Bearer $KEY" -H 'Content-Type: application/json' \
  -d '{"cash":1000000000,"base":0}' https://<host>/auth/deposit
curl -H "Authorization: Bearer $KEY" https://<host>/auth/api-keys
curl -X DELETE -H "Authorization: Bearer $KEY" https://<host>/auth/api-keys/<id>
curl -X PATCH -H "Authorization: Bearer $KEY" -H 'Content-Type: application/json' \
  -d '{"cancel_on_disconnect":false}' https://<host>/auth/account
```

---

## 4. Unified authentication in `xynthex-gateway` (REST, WS, FIX, SBE)

### 4.1 Token format

`xynthex-auth` signs compact versioned tokens with an Ed25519 private key (for example, `xy1.<base64url(payload)>.<base64url(sig)>` — a custom compact binary/JSON payload rather than `JWT` headers, keeping parsing strict and tiny). Payload fields:

- `v`: format version (`1`)
- `jti`: 16-byte UUID (key/token identifier for revocation)
- `acc`: `u32` (`AccountId`)
- `kind`: `web` | `api`
- `prof`: `retail` | `market_maker`
- `iat`, `exp`: Unix seconds

### 4.2 `AuthMode` across all four edges

Refactor `crates/xynthex-gateway/src/auth.rs` so `Credentials` and `xynthex-ws::config::Tokens` delegate to a shared `AuthVerifier`:

```rust
pub enum AuthMode {
    /// Existing constant-time static secrets/tokens (CLI, local dev, tests).
    Static(StaticCredentials),
    /// Ed25519 signature verification + revocation list (plus optional static operator).
    Signed(SignedVerifier),
}
```

- **Zero outbound I/O in `serve`:** `serve` receives `auth_public_key` at startup in `GatewayConfig` (written to `/dev/shm/config.json` by `serve-entrypoint.sh`). Verification is pure CPU signature validation + `exp` check + short-locked `BTreeSet<Uuid>` / `BTreeMap<AccountId, i64>` (`revoked_before`) lookup.
- **Immediate revocation & session kick (issue #26, ADR 0021):** `serve`'s operator-authenticated `POST /api/v1/admin/revoke` takes `{ jti, account_id, revoked_before, expires_at }`. When `xynthex-auth` revokes an API key or deletes a guest account, it posts the revocation to `serve`; `serve` records the `jti` (or the account), keeps it in `<runs_dir>/revocations.json` until `expires_at` so later runs refuse the key too, and closes every open session authenticated with it at once: WS with close code `4003` and reason `NotAuthorized:revoked`, FIX with `Logout` (58 = `NotAuthorized:revoked`), SBE order entry with FIXP `Terminate` (`NotAuthorized:revoked`), SBE market data with `MdLogonReject` `NotAuthorized`; the order sessions close `CloseReason::Operator` on the tape. Revoking one key leaves the account's other keys' sessions open; deleting a guest closes them all.
- **Dynamic FIX `SenderCompID` validation:** Today `FixConfig::comp_ids` (`crates/xynthex-fix/src/edge.rs`) is a static `BTreeMap<String, AccountId>`. With dynamic `AccountOpen`, `CompIdLookup` and `FixApp` validate that `SenderCompID (49)` matches `ACC<account>` (or `ACC<account>-2` when the authenticated token carries `prof = market_maker`) for the `AccountId` proven by `Password (554)`, rather than requiring every future `AccountId` in a static map at startup. Static `comp_ids` remains supported in `Static` mode.
- **Protocol mapping (one API key for all 4 protocols):**
  - **REST:** `Authorization: Bearer <token>`
  - **WebSocket:** `hello.token = <token>`
  - **FIX 4.4:** `SenderCompID (49) = ACC<account>` (or `ACC<account>-2` for `market_maker`), `Password (554) = <token>`
  - **SBE Order Entry & Market Data:** `Logon` / `MdLogon` credential field = `<token>`

---

## 5. Dynamic accounts and deposits in the core (`AccountOpen` & `AccountAdjust`)

### 5.1 `VenueInput::AccountOpen` (post-M2/M4 core change)

Per `design-continuous-market.md` section 9.3, add a class-0 deterministic input to `crates/xynthex-core/src/venue.rs`:

```rust
pub struct AccountOpen {
    pub account: AccountId,
    pub cash: CashQ,
    pub base: BaseQ,
    pub inbound_latency_ns: u64,
    pub max_sessions: u32,
    pub cancel_on_disconnect: bool,
    pub feed: FeedId,
}
```

- **Execution inside `Venue::apply`:**
  1. Reject (`VenueOutput::AccountOpenRejected`) if `account` is `RESERVED_ACCOUNT`, already present in `self.accounts` (or internal agent/system accounts), `cash < 0` or `base < 0`, `cash > MAX_EXTERNAL_ENDOWMENT` or `base > MAX_EXTERNAL_ENDOWMENT`, `max_sessions == 0`, `inbound_latency_ns > MAX_INBOUND_LATENCY_NS`, or `feed` is undeclared.
  2. Register `account` in `self.accounts`, `Sessions` external metadata, and `Ledger` (`LedgerAccount::Participant(account)`).
  3. Apply initial balances through `LedgerInput::Endowment { seq, t, grants: [(account, cash, base)] }` (`crates/xynthex-core/src/ledger/mod.rs`), preserving zero-sum accounting against `LedgerAccount::External` and marking `positions`/balances dirty (`crates/xynthex-core/src/dirty.rs`).
  4. Emit `CoreOutput::Posting` entries and `VenueOutput::AccountOpened(open)`.
- **Checkpoint (`XM9-M2`) & Tape (`crates/xynthex-tape`):**
  - `Venue::accounts` and `Sessions` external metadata move from immutable config-only fields to dynamic class-A checkpointed state (requiring a checkpoint schema bump and `migrate` hook in `crates/xynthex-core/src/checkpoint/mod.rs`).
  - Record `VenueInput::AccountOpen` with a new `xenc` tape frame kind so `xynthex replay` and `xynthex verify` remain bit-identical across `x86_64` Linux and `aarch64` macOS.

### 5.2 Mid-run deposits via `XM9-M4` `VenueInput::AccountAdjust`

`XM9-M4` already defines the class-0 core input `VenueInput::AccountAdjust(AccountAdjust { account, cash: i128, base: i128 })`:

- `Venue::adjust` verifies `self.accounts.contains(&adjust.account)` and calls `LedgerInput::Adjust` against `LedgerAccount::External`, emitting `CoreOutput::Posting` and `VenueOutput::AccountAdjusted` (or `VenueOutput::AccountAdjustRejected` when unknown or withdrawing below zero).
- **Gateway & Auth flow for "Add Funds":**
  1. User requests a deposit (`cash > 0` and/or `base > 0`) at `POST /auth/deposit`.
  2. `xynthex-auth` validates positive deltas, optional faucet limits, and cumulative ceiling within `MAX_EXTERNAL_ENDOWMENT` (`1_000_000_000_000_000`), and calls operator-authenticated `POST /api/v1/admin/account/adjust` on `serve`.
  3. `serve` validates and pushes `VenueInput::AccountAdjust` into the bounded ingress queue (respecting `IngressLimits`), returning 202 once it is queued, or `IngressFull`. The 202 does not say that it was applied: a withdrawal past a balance ends in `AccountAdjustRejected` on the tape, with nothing posted and nothing told to the caller.
  4. For Google users, `xynthex-auth` can also save preferred initial `cash` / `base` for future worlds/runs.

### 5.3 Operator account admission endpoint

Expose operator-authenticated `POST /api/v1/admin/account/open` on `serve` (accessible only on the internal Swarm network with `operator` token) so `xynthex-auth` admits newly registered Google or guest accounts into the live world/run via bounded ingress.

---

## 6. Minimum bots and Admin configuration

### 6.1 Configurable `RFullConfig` / `continuous` parameters in `serve`

Extend `parse_config` (`crates/xynthex-scenarios/src/serve.rs`) to accept an optional `bots` block (defaulting to current preset values when omitted so existing configs stay valid):

- `noise_traders` (takers): `1..=MAX_NOISE_TRADERS` (`2_000` in `rfull.rs`, default `50`).
- `options_mms`: `1..=10` (bounded today by `OMM_FIRST = 21` and `ARB = 31` in `rfull.rs`; can be raised later if internal ID ranges are shifted in a new config schema).
- `ladder`: `{ levels: 1..=MAX_LADDER_LEVELS, step: 1..=MAX_LADDER_STEP }`.
- `arbitrageur`: `bool`.
- `feedback`: `"exogenous"` or `{ "linear_impact": { ... } }` (ADR 0017), enabling taker flow to move the underlying index dynamically when desired.
- *(Optional phase 2)* `linear_mms_per_book`: multiplier for linear makers (Spot, Futures, Perp) if admins need multiple competing internal linear market makers per book.

### 6.2 Entrypoint & Admin workflow

1. `serve-entrypoint.sh` queries `auth` (`GET /internal/admin-config` with an internal shared token, or falls back to safe defaults if `auth` is temporarily unreachable during boot) before rendering `/dev/shm/xynthex/config.json`.
2. `serve-entrypoint.sh` configures `auth_public_key`, default `external` accounts (plus active Google accounts from `auth` when starting a fresh run prior to `XM9-M5`), and `max_sessions` rules.
3. **Admin actions in UI:**
   - **Save for next run/restart:** Updates `admin_config` in PostgreSQL; takes effect at the next run or restart.
   - **Apply now:** Saves `admin_config` and calls operator `stop` on the active run so `serve` closes cleanly and boots immediately with the new maker/taker counts.
4. **Optional hot scaling (`bot-fleet`):** If scaling bots mid-segment without any restart becomes necessary later, an external `bot-fleet` worker can connect over SBE using the reserved `900..999` account range and start/stop maker or taker bots dynamically on admin request.

---

## 7. Pluggable rate limiting (`Disabled` by default)

The gateway part is built as ADR 0020 (edge rate limits): the limits,
rejects and configuration live there.

Both `xynthex-gateway` (serving REST, WS, FIX, SBE) and `xynthex-auth` include a shared `RateLimitPolicy` configuration:

```rust
pub enum RateLimitPolicy {
    /// Default at launch: zero-cost bypass, no locks or counters.
    Disabled,
    TokenBucket {
        per_account_rps: NonZeroU32,
        per_account_burst: NonZeroU32,
        per_ip_rps: NonZeroU32,
        per_ip_burst: NonZeroU32,
    },
}
```

- **Fast path when `Disabled`:** An enum check or `Option<Arc<RateLimiter>>` (`None`) performs zero atomic writes or map lookups per message, guaranteeing zero performance impact at launch.
- **When enabled later (via env vars or `admin_config`):**
  - `xynthex-gateway`: enforced at message admission before pushing to ingress (REST middleware, WS frame loop, FIX `NewOrderSingle` / `OrderCancelReplaceRequest` handler, SBE order-entry handler).
  - `xynthex-auth`: enforced on `/auth/guest`, `/auth/api-keys`, and `/auth/deposit` via Axum/Tower layer.
  - **Protocol rejections:** REST returns `429 Too Many Requests` (`Retry-After`); WS/SBE map to a typed `RateLimited` business reject; FIX returns `BusinessMessageReject` / `OrderCancelReject` (`RateLimited`).

---

## 8. Frontend changes (`frontend/`)

1. **Runtime config (`/config.json`):** Rendered by `web` container startup from env vars (`apiOrigin`, `googleEnabled`, `guestEnabled`, `fixEndpoint`, `sbeOeEndpoint`, `sbeMdEndpoint`) so the React app knows the separate REST/WS TLS origin and displays accurate FIX/SBE endpoints without hardcoding hostnames in the bundle.
2. **Login screen (`frontend/src/ui/TokenGate.tsx`):**
   - Primary actions: **Continue with Google** and **Try with Temporary Account** (explicitly noting deletion on logout or after 24h of inactivity).
   - Collapsible **Operator / Direct Token** section preserving the existing manual token flow for operators and local dev.
   - On login, the app fetches a short-lived Ed25519 gateway token from `POST /auth/gateway-token`, keeps it strictly in memory (`tokenStore.ts` / React state, never `localStorage`), and refreshes it silently while the session cookie is valid.
3. **Account drawer / page:**
   - Displays current identity (`Google` or `Temporary` + expiry countdown), `AccountId`, and `SenderCompID`.
   - **API Keys:** Create, label, copy once, and revoke keys; copyable connection examples for REST, WS, FIX, and SBE.
   - **Trading Profile:** Toggle `Retail` (`max_sessions = 1`) vs. `Market Maker` (`max_sessions = 2`) and `cancel_on_disconnect` default.
   - **Add Funds:** Form to deposit `USDC` and/or `XYZ` into the live market (calling `POST /auth/deposit` -> `AccountAdjust`) and optionally save default starting balances for Google accounts.
   - **Logout / Delete Temporary Account:** Ends session immediately.
4. **Admin panel (conditional on `is_admin === true`):**
   - Controls for `noise_traders` (takers), `options_mms`, `ladder` depth/step, `arbitrageur`, `feedback` (`exogenous` vs. `linear-impact`), rate-limiter policy (off by default), and run/world speed/stop controls.

---

## 9. Delivery sequence and verification gates

Work proceeds in strict dependency order to avoid overlapping edits to `xynthex-core` and checkpoint schemas:

### Step 0 — Complete and merge XM9-M2 and XM9-M4

1. Finish `XM9-M2` review fixes (notably bounded allocation in `checkpoint/codec.rs`, header migration hook, and minor findings), pass `make ci-check` + checkpoint gates, and merge.
2. Complete independent review of `XM9-M4` (`AccountAdjust`, `continuous` preset, roll-aware agents, nightly soak), resolve any conflicts with `XM9-M2`, pass gates, and merge.

### Step 1 — Core & Gateway foundations

1. Add `VenueInput::AccountOpen` in `xynthex-core`, `xynthex-tape` frame encoding, and `checkpoint/mod.rs` schema migration + golden/split-anywhere tests.
2. Expose operator-authenticated `POST /api/v1/admin/account/open`, `POST /api/v1/admin/account/adjust`, and `POST /api/v1/admin/revoke` on `xynthex-ws`.
3. Add `AuthMode` (Ed25519 + revocation set + dynamic FIX `SenderCompID` validation + static fallback) and `RateLimitPolicy::Disabled` to `xynthex-gateway`, wired into `xynthex-ws`, `xynthex-fix`, and `xynthex-sbe`, plus configurable CORS on `xynthex-ws`.
4. Extend `serve::parse_config` with configurable `bots` parameters and `auth_public_key`.

### Step 2 — `crates/xynthex-auth` and Swarm / TLS deployment

1. Request owner approval for new workspace dependencies (`sqlx`, `ed25519-dalek`, OIDC/HTTP client for `xynthex-auth` only).
2. Implement `crates/xynthex-auth` + PostgreSQL migrations + `.sqlx/` offline cache + integration tests against real PostgreSQL (`rules/global_rules.md` Part I section 10).
3. Update `Docker/Dockerfile.auth` (new), `Docker/serve-entrypoint.sh`, `Docker/nginx.conf.template`, `Docker/nginx-security-headers.conf`, and `Docker/docker-compose.yml` with TLS proxy routing and env-configured ports.

### Step 3 — Frontend UI

1. Add runtime `/config.json` loader and cross-origin REST/WS client support.
2. Update `TokenGate.tsx` with Google OIDC, temporary account creation, and collapsible operator login.
3. Build Account (API keys, profile, Add Funds via `AccountAdjust`, logout) and Admin (maker/taker bot config, run control) views.

### Verification gates

- `make ci` / `make ci-check` (formatting, `clippy` determinism bans, `f64-gate`, `float-literal-gate`, `wrapping-gate`, `doc`, workspace tests, `released-deps`, `release-metadata`, `mr-refs`).
- `make gate` (replay determinism, checkpoint split-anywhere, and cross-arch `x86_64` Linux / `aarch64` macOS tape hash checks including `AccountOpen` and `AccountAdjust`).
- `make frontend-ci` (format, ESLint `--max-warnings 0`, TypeScript `strict`, Vitest, Vite build).
- `make private-refs` (`scripts/private-refs-gate.sh` clean across all commits and artifacts).
