# Option-Chain-OrderBook-FrontEnd

Inventory at `origin/main` SHA `3e793a1` (`chore: release v0.1.1 (#43)`). All `file:line` references are relative to the repo root at that SHA.

## Purpose

Reference only for Xynthex. Nothing here is reused as a dependency; the Xynthex web frontend is built from scratch. This repo is a SvelteKit "Market Maker Console" (branded "QuotePro", `src/lib/components/Sidebar.svelte:23-24`) for the Option-Chain-OrderBook-Backend: operational controls for the market maker, a live quote matrix, a live call/put depth ladder with trade tape, a live fills monitor, and placeholder pages for risk and P&L (`README.md:11-18`). It is an operator console for one quoting engine, not a trading terminal: there is no manual order entry screen.

## Version and release status

- `package.json:3`: `"version": "0.1.1"`, `"private": true` (`package.json:4`). Not a crate; not published to npm.
- Git tags: `v0.1.0`, `v0.1.1`. GitHub releases: `v0.1.1` (Latest, 2026-09-19) and `v0.1.0 "first honest, authenticated console"` (2026-07-10).
- 63 commits on main. The last feature work (2026-07-10) was cancel-all filters (#39), WS deltas on `/depth` (#40) and dropping the controls per-price-tick rebuild (#41); #42 bumped dependencies, #43 cut v0.1.1.
- License: `README.md:156-158` says MIT, but there is no `LICENSE` file in the tree and `gh repo view` reports no detected license.

## Stack

There is no `dependencies` block at all: everything is a devDependency compiled into the bundle (`package.json:19-44`).

| Concern | Choice and version (package.json) |
| --- | --- |
| Framework | SvelteKit `@sveltejs/kit ^2.70`, Svelte `^5.57` in runes mode (`$state`, `$derived`, `$effect`, `$props`) |
| Language | TypeScript `^6.0`, `svelte-check ^4.7` |
| Build | Vite `^8.3` with `@sveltejs/vite-plugin-svelte ^7.3`; `@sveltejs/adapter-node ^5.5` is the active adapter (`svelte.config.js:1,8-10`); `adapter-auto ^7.0` is installed but unused |
| State | `svelte/store` writables and deriveds only (`src/lib/stores/*.ts`); no external state library |
| Styling | Tailwind CSS `^4.3` via `@tailwindcss/vite`; CSS-first tokens in `@theme` (`src/app.css:5-16`); Manrope and Material Symbols loaded from Google Fonts (`src/app.html:9-16`) |
| Charting / grid | Not found. Ladders and tables are hand-written CSS grid and `<table>` markup; depth bars are absolutely positioned divs with inline width (`src/routes/depth/+page.svelte:151-158`) |
| Tests | Vitest `^5.0` (jsdom `^30.1`), `@testing-library/svelte ^5.4`, `@testing-library/jest-dom ^7.0`, `@vitest/coverage-v8 ^5.0` (`vite.config.ts:24-29`) |
| Lint / format | ESLint `^10.10` + `typescript-eslint ^8.70` + `eslint-plugin-svelte ^3.23` + `eslint-config-prettier` (`eslint.config.js:1-16`); Prettier `^3.9` with tabs, single quotes, width 100 (`.prettierrc`) |
| Runtime | Node 22 (CI and `Docker/Dockerfile:2,19`); container serves on port 3000 (`Docker/Dockerfile:38-43`) |

## Structure, screens and key components

Layering (`README.md:63-96`): `src/lib/api` (typed REST client, WS client, token holder) is imported by `src/lib/stores` (one store per domain), which routes and components consume. The data layer never imports a store (`src/lib/api/auth-token.ts:1-6`).

App shell: `src/routes/+layout.svelte:35-47` renders `Sidebar` + `Header`, and swaps the routed page for `AuthGate` until a JWT is adopted. `systemStore` and `controlsStore` start only once authenticated (`+layout.svelte:24-32`). `/` redirects to `/controls` (`src/routes/+page.svelte:5-7`).

| Route | What it shows | Data source |
| --- | --- | --- |
| `/controls` (602 lines) | Master quoting switch (confirm on halt), spread multiplier / size scalar / directional skew sliders (`controls/+page.svelte:355-410`), live underlying price list (`:274`), scoped cancel-all "Danger Zone" (`:14-54`), per-instrument quoting toggles (`:541-568`); "Reset Defaults" and "Recalibrate Vol Surface" are disabled placeholders (`:326`, `:504`) | `controlsStore`, `marketStore` |
| `/quotes` | Quote matrix: calls left, strike centre, puts right, 9-column grid per strike (`quotes/+page.svelte:121-163`); Greek/P&L stat cards are placeholders (`:75-87`) | `marketStore` (WS `quote` frames) |
| `/depth` | Underlying / expiration / strike selectors, CALL and PUT ladders side by side with cumulative depth bars, spread row, moneyness badge, Live/Syncing/Disconnected badge, Resync button, trades tape (`depth/+page.svelte:135-194, 237-269, 434-487`); Greeks and IV render `—` (`:210-222, 352-355`) | `depthStore` (WS `orderbook` + `trades` channels) |
| `/executions` | Session fills table, fills received counter, average edge (`executions/+page.svelte:77-97`) | `executionsStore` (WS `fill`) |
| `/risk`, `/pnl` | Static layouts with an empty `positions` / `strategies` array and "not provided by the backend" placeholders (`risk/+page.svelte:14-16`, `pnl/+page.svelte:13-15`) | none |

Reusable components: `ConfirmDialog.svelte` (native `<dialog>` for focus trap, Esc, backdrop; `:24-40`), `AuthGate.svelte` (paste a token or mint one with the bootstrap secret and chosen permissions; `:5-24`), `Header.svelte` (connection pill, latency with staleness, kill switch, session expiry warning, identity; `:34-131`).

Order entry: absent. `api.addOrder` / `api.cancelOrder` are typed (`src/lib/api/client.ts:134-157`), as is `getUnderlying` (`GET /underlyings/:u`, `client.ts:87`), but no page calls them (`README.md:115`). Positions: absent (see Gaps).

## Backend integration

REST (`src/lib/api/client.ts`). Base `/api/v1` (`:21`), `/health` unprefixed (`:65`). Every call goes through `fetchApi` (`:34-59`): JSON headers, `Authorization: Bearer <jwt>` when a token is held, a 401 (except on `/auth/token`) fires `notifyUnauthorized` which drops the session, and non-2xx throws `ApiError` with `status` and the backend's `{error, code}` envelope message. Endpoints actually called by pages or stores: `POST /auth/token`, `GET /underlyings`, `GET /underlyings/:u/expirations`, `GET .../expirations/:e/strikes`, `GET /prices`, `GET /prices/:symbol`, `GET /controls`, `POST /controls/kill-switch`, `POST /controls/enable`, `POST /controls/parameters`, `GET /controls/instruments`, `POST /controls/instrument/:symbol/toggle`, `DELETE /orders/cancel-all?underlying&expiration&side&style` (`README.md:102-113`, `client.ts:174-191`). Typed but unused: `/stats`, create/delete underlying, create expiration/strike, strike and option book getters, `addOrder`, `cancelOrder`, `getQuote`, REST `snapshot?depth=`, `POST /prices` (`README.md:115`).

Wire unit contract is documented once at the top of the client (`client.ts:1-19`): option prices and strikes are integer cents; `/prices` is dollars; `size_scalar` is a fraction in [0, 1] everywhere. Each store converts exactly once at its boundary (`depth.ts:93`, `market.ts:156,179-180`, `executions.ts:63-64`, `controls.ts:79-85`).

WebSocket (`src/lib/api/websocket.ts`). One singleton per tab at `ws(s)://<host>/ws` (`:406-416`); the dev server proxies `/api` and `/ws` to `localhost:8080` (`vite.config.ts:11-22`). The JWT travels as `?token=` because browsers cannot set upgrade headers (`:4-7, 239`); no token means `connect()` is a no-op (`:226-230`). Frames are `{type, data}` JSON (`:179-191`), fanned out to a `Set` of handlers (`:256-263`); each store registers and filters its own types.

- Broadcast frames (no subscribe): `quote` (strike in cents, `:26-44`), `fill` (price and edge in cents, no timestamp, `:46-59`), `config` (`:61-70`), `price` (`price_cents`, `:72-79`), `connected`, `heartbeat` (server `timestamp`, `:88-93`).
- Channel frames: client sends `{action:"subscribe"|"unsubscribe", channel:"orderbook", symbol, depth}` or `channel:"trades"` (`:342-361`). Server answers `subscribed`/`unsubscribed`, then `orderbook_snapshot {channel, symbol, sequence, bids, asks}` best first (`:107-118`), `orderbook_delta {symbol, sequence, changes:[{side, price, quantity}]}` where quantity is the resulting level total and 0 removes the level (`:126-139`), and `trade {trade_id, symbol, price, quantity, timestamp_ms, maker_order_id, taker_order_id}` (`:142-154`).
- Instrument id is `UNDERLYING-EXPIRATION-STRIKE-C|P`, strike in cents (`depth.ts:266-269`, `websocket.ts:337-341`).

Snapshot plus delta reconciliation (`src/lib/stores/depth.ts:185-218`): the raw book per symbol is a `Map<priceCents, qty>` per side (`:76-82`). A snapshot replaces the raw book and records `sequence`. A delta is dropped if no snapshot is held yet (`:200`) or if `sequence <= last` (duplicate around a resync, `:202`). If `sequence > last + 1` the store deletes the sequence, flips the UI to not live / loading and calls `resyncOrderbook`, which re-sends the subscribe so the backend emits a fresh snapshot (`:203-213`, `websocket.ts:368-373`). Otherwise changes are applied and the book is re-projected. Trades are de-duplicated by `trade_id` because a reconnect replays the trades subscription (`depth.ts:229-235`). Backend errors are only claimed while waiting for a snapshot (`:236-240`).

Reconnection (`websocket.ts:198-398`): desired subscriptions are kept in `bookSubscriptions` / `tradeSubscriptions` and replayed on every `onopen`, so a reconnect doubles as a book resync (`:208-212, 241-254`). Backoff is `1000 * 2^attempt` ms, at most 10 attempts, then it logs and stops (`:382-397`); there is no jitter and no cap per step. A deliberate `disconnect()` cancels any pending backoff timer and suppresses auto-reconnect; a later explicit `connect()` re-arms it (`:232-235, 291-304`). Stale `isConnecting` is cleared on disconnect so a fast re-login is not swallowed (`:293-295`).

Liveness: `systemStore` polls `ws.isConnected` every second and only emits on change (`system.ts:64-75`); latency is `|now - heartbeat.timestamp|`, i.e. one-way and clock-skew dependent, capped at 999 ms, marked stale after 5 s without a heartbeat (`system.ts:15-17, 36-47`). The backend sends a heartbeat every 30 s (backend `src/api/websocket.rs:548`), so the latency badge reads stale for about 25 s of every 30.

Auth lifecycle (`src/lib/stores/auth.ts`): JWT decoded client-side without verification (`:43-58`), stored in `sessionStorage` key `ocob.jwt` (`:30, 127`), warning 5 min before expiry, drop 30 s before `exp` (`:31-34, 130-137`), drop on backend 401 (`:158-160`). Permissions `read` / `trade` / `admin` gate UI via derived stores `isAdmin`, `canTrade` (`:214-221`).

## Performance notes

Only what the code and commits state; no measured figures exist in the repo.

- `marketStore.handleWsMessage` returns early for frames it does not model so heartbeat/fill/config frames do not notify subscribers and re-derive the quote matrix (`market.ts:145-149`).
- `allExpirations` is computed once at the end of `init()` instead of in a `derived`, so per-tick consumers get a stable reference (`market.ts:38-44, 116-121`; used at `controls/+page.svelte:21-25`).
- `controlsStore` ignores `price` frames; previously it rebuilt `instruments` on every price tick, an O(instruments) allocation per frame (issue #38, commit `27030d6`; `controls.ts:152-166`).
- `systemStore` emits only when `connected` or `latencyStale` change, so the Header does not re-render every second on every route (`system.ts:64-75`).
- Depth raw book is capped at `MAX_RAW_LEVELS = DEPTH_LEVELS * 4 = 40` per side; the worst-priced tail is evicted so a long subscription cannot grow and re-sort an unbounded map (`depth.ts:158-170`). Display is the top 10 levels (`depth.ts:71`).
- Bounded lists: trade tape 50 (`depth.ts:74`), fills table 200 with a separate total counter (`executions.ts:40-41`).
- Still present: every applied delta re-sorts the whole raw side and allocates new level arrays (`depth.ts:84-98, 217`); every `quote` frame rebuilds the full matrix for the selected expiry (`quotes/+page.svelte:14-16`, `market.ts:299-310`) because `marketStore` mutates its `Map`s in place and re-emits the same state object. `market.init()` fetches expirations sequentially per underlying (`market.ts:104-114`).

## Tests and gate state

- Tooling: Vitest in jsdom with globals, `vitest-setup.ts` loads jest-dom and polyfills `HTMLDialogElement.showModal/close` (`vitest-setup.ts:1-17`). Network is fully mocked; `makeFakeWsClient()` exposes `emit()` to push frames into stores (`src/lib/__tests__/mocks.ts:8-35`). WS backoff tests use fake timers (`websocket.test.ts:54, 84`).
- Count: 9 test files, about 117 `it(` cases: controls 32, depth 19, market 15, websocket 15, auth 11, system 9, executions 6, client 5, ConfirmDialog 5. No route/page tests; no E2E (Playwright not found).
- Scripts (`package.json:6-17`): `dev`, `build`, `preview`, `check`, `check:watch`, `lint`, `format`, `format:check`, `test`, `test:watch`, `test:coverage`, `validate` (check + lint + format:check + test + build).
- CI: one workflow `.github/workflows/ci.yml` on push and PR to main, Node 22, `npm ci`, then check, lint, prettier check, test, build (`ci.yml:29-45`); actions pinned by SHA.
- CI status of main: the last 5 runs all `success` (latest: run 35424737130 for #43, 2026-09-19).

## Dependencies on the other repos

- Runtime coupling only, over HTTP and WS; no shared package or generated types. All wire types are hand-written in `client.ts` and `websocket.ts`, with comments citing backend issues (#81 snake_case controls, #82 fraction `size_scalar`, #129 WS book channels; `client.ts:225-231`, `depth.ts:4`).
- No version negotiation: the frontend never calls `/health` (which returns `version`, `client.ts:65`) and there is no API version check beyond the `/api/v1` prefix.
- Drift against the backend at the SHA pinned for this inventory (`35f43ea`, v0.6.0): the backend now routes `/positions`, `/executions`, `/orders`, `/orders/bulk`, `.../orders/market`, `.../greeks`, `.../chain`, `/underlyings/:u/volatility-surface`, `.../last-trade`, `.../ohlc`, `.../metrics` and `/admin/snapshots` (`src/api/routes.rs:53-140` in the backend), plus WS `batch_subscribe` / `batch_subscribed` / `subscriptions` (`src/api/websocket.rs:202-220, 914` in the backend). The frontend's README and placeholders still state that Greeks, positions and fills history are "not provided by the backend" (`README.md:129-131`, `risk/+page.svelte:14-16`).

## Reusable ideas for the Xynthex frontend

Copy:
- One documented wire unit contract at the client boundary and a single conversion site per store (`client.ts:1-19`, `depth.ts:93`). Xynthex should do the same with integer ticks and lots per instrument.
- Snapshot plus sequenced delta with gap detection, duplicate drop, and resync by re-subscribe; deltas carry resulting level quantity, not increments, which makes reapplication idempotent (`depth.ts:185-218`, `websocket.ts:120-139`).
- Client keeps the desired subscription set and replays it on every open, so reconnect and resync share one code path (`websocket.ts:208-254`).
- Truthful stream state: a ladder shows Live only after a snapshot is applied and flips to Syncing on a gap or manual resync; Disconnected wins over both (`depth/+page.svelte:237-258`, `depth.ts:62-63, 209, 290`).
- Per-field request generations for slider-driven commands so out-of-order responses never snap the control back; optimistic apply then adopt the server echo (`controls.ts:87-144`). Session generation for re-init (`controls.ts:148-150, 188`).
- In-flight guards on destructive commands and explicit intent (`halt` always halts, `resume` always resumes) instead of a toggle (`controls.ts:55-59, 216-262`); confirm dialog text and result banner built by the same formatter (`controls.ts:36-52`).
- Honest placeholders: missing data renders `—` and an explicit "not provided" note, never 0 (`quotes/+page.svelte:58-70`, `depth/+page.svelte:210-222`).
- Stores emit only on real change; precompute stable references off the hot path (`market.ts:145-149`, `system.ts:64-75`).
- Testable store pattern: a fake WS client with `emit()` (`mocks.ts:8-35`) and pure projection functions exported for tests (`projectBook`, `buildQuoteMatrix`).

Avoid:
- A depth-limited snapshot plus a book stream with holes. Eviction only drops levels past 40 per side (`depth.ts:162`), so it is not the cause of the thinning ladder. The cause is the 10-level snapshot cap (`depth.ts:278-279`; backend default depth 10, backend `src/api/websocket.rs:948`) combined with market-maker changes never arriving as deltas: after top levels go away the ladder thins out until the next resync. Xynthex should snapshot the full book, or let the server own the visible depth, and stream every mutation.
- A book stream that omits market-maker requotes (`websocket.ts:124`, `README.md:130`): in Xynthex every agent's order must move the book.
- Mutating `Map`s in place inside one big store and re-emitting the whole state (`market.ts:150-206`); prefer per-instrument stores or keyed fine-grained state so one tick re-renders one row.
- A heartbeat staleness threshold shorter than the server's heartbeat interval: 5 s on the client (`system.ts:16-17`) against 30 s on the server (backend `src/api/websocket.rs:548`).
- Full re-sort per delta (`depth.ts:84-98`); keep sorted arrays and patch in place.
- Reconnect that gives up silently after 10 attempts with no jitter and no UI signal beyond "Disconnected" (`websocket.ts:382-386`).
- Latency from server wall-clock timestamps (`system.ts:41`); on a deterministic clock show sim time and wall lag separately.
- String-parsed instrument ids and `'call' | 'put'` unions spread across every layer (`depth.ts:268-269`, `market.ts:176`, `client.ts:123-162`).
- JWT in the WS query string (`README.md:121, 132`); acceptable for a lab, but say so.

## Gaps for Xynthex

| Need | Status | Evidence |
| --- | --- | --- |
| Spot book | Absent | Only an underlying price (`/prices`, WS `price`) is shown; no spot order book (`market.ts:10-18`, `controls/+page.svelte:274`) |
| Dated futures | Absent | No futures types, routes or symbols; style is `'call' \| 'put'` only (`client.ts:123`) |
| Perpetual swap and funding display | Absent | Not found anywhere in `src/` |
| Option chains | Partial | Quote matrix per underlying and expiry (`quotes/+page.svelte`); ladder for one strike pair at a time (`depth.ts:262-282`); no Greeks or IV (`depth/+page.svelte:210-222`) |
| Multi-expiry navigation | Partial | A `<select>` per page for expiration (`quotes/+page.svelte:108-116`, `depth/+page.svelte:305-320`); no expiry tabs, term structure, or cross-expiry view |
| Multi-instrument ladders | Absent | `depthStore` tracks exactly a call and a put leg (`depth.ts:147-148, 155-156`) |
| Manual order entry | Absent | `addOrder` typed but unused (`client.ts:134-145`, `README.md:115`) |
| Open orders / cancel one | Partial | Only scoped cancel-all (`controls/+page.svelte:14-54`); no open orders view |
| Positions and margin views | Absent | Empty `positions` array and "Margin Utilization" card rendering `—` (`risk/+page.svelte:14-31`) |
| P&L | Absent | Empty `strategies` array (`pnl/+page.svelte:13-15`) |
| Fills / trade tape | Present | Session fills (`executions.ts`), per pair trade tape (`depth.ts:219-235`); no history (`executions.ts:5-6`) |
| Replay / time controls for a deterministic clock | Absent | No sim time, pause, step or speed control; timestamps are local receipt or wall clock (`executions.ts:29-30`, `depth.ts:44-45`) |
| Agent monitoring | Absent | Only one market maker's global controls and per-instrument quoting toggles (`controls.ts:5-23`); fills carry no agent id (`websocket.ts:46-59`) |
| Connection health | Present | `systemStore` connected / latency / stale (`system.ts`), Header pill (`Header.svelte:38-77`) |
| Auth and permissions | Present | `auth.ts`, `AuthGate.svelte`; probably more than a local lab needs |

Hard-wired assumptions: the option instrument id format and strike in cents (`depth.ts:266-269`, `websocket.ts:31-35`); the quote key `symbol:expiration:strike:style` (`market.ts:176, 243`); the call/put pairing of every chain view (`market.ts:288-310`); one market-maker engine with one global parameter set (`controls.ts:5-18`); USD formatting with 2 decimals (`depth/+page.svelte:130-132`). Multiple underlyings are supported in lists and selectors, but nothing models more than one product type.

## Suggested upstream issues

1. Consume the endpoints the backend v0.6.0 (35f43ea) exposes and retire stale placeholders: `/positions` on `/risk`, `/executions` as fills history on `/executions`, `.../greeks` on `/depth`, and update `README.md:123-131` accordingly. This clearly benefits the existing console because its pages currently claim the data does not exist.
2. Add a `LICENSE` file matching the MIT statement in `README.md:156-158`.
3. Surface "reconnect gave up" in the UI and add jitter or a step cap to the backoff (`websocket.ts:382-397`).
4. Optional: request full depth on the WS snapshot so the ladder does not thin out after top-level removals (`depth.ts:278-279`); the backend side is the missing requote deltas (Option-Chain-OrderBook-Backend.md issue 11).
5. Align the heartbeat staleness threshold (`system.ts:16-17`, 5 s) with the backend heartbeat interval (30 s, backend `src/api/websocket.rs:548`), or have the backend beat faster.
