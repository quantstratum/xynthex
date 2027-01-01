# ADR 0015: frontend stack details and repository location

Status: proposed. The location was decided by Joaquin on 2026-11-10; the
rest is pending consensus of COORDINATOR and REVIEWER. Closes X-M4
plan decision D10 (slice XM4-04) and completes ADR 0005, which left
"state, charting, build tooling" to later design.

## Decision

Each choice names its source, or is marked **new** when this ADR makes
it. FE-OCOB and BE-OCOB are the inventories
`Option-Chain-OrderBook-FrontEnd.md` and `Option-Chain-OrderBook-Backend.md`;
FE-OCS is the review of a private frontend of OptionChain-Simulator, not
published. Versions are not fixed here:
each is pinned exactly in the lockfile, chosen in XM4-17.

### Location (D10, decided 2026-11-10)

The frontend lives in this repository, in `frontend/`, with its own CI
job on Linux. The protocol and its consumer change in one MR, and exit
gate item 7 runs in this pipeline.

### 1. Build, package manager and isolation from the core

- Vite builds a static bundle, with TypeScript in `strict` mode (both
  inventories, "Stack"); npm, a committed `package-lock.json` and
  `npm ci` (FE-OCOB, "Tests and gate state"). **New:** one Node line,
  pinned in `frontend/.nvmrc` and in the CI image tag, with a check
  that the two agree, as for the Rust pin.
- **New:** `frontend/` holds no `Cargo.toml` and is not a workspace
  member. The core fingerprint hashes only the source trees of the four
  core crates (CORE 10.2), so a frontend change never moves it. ADR
  0014 adds margin-rs to the core set as a pinned release with its
  checksum, not as a source tree, so this still holds. No
  `build.rs` calls Node and no binary embeds the bundle: `make ci` and
  both Rust jobs need no Node. `node_modules/` and `dist/` are ignored.
- **New:** `serve` serves the built bundle from a configured directory on
  the WS and REST origin, so the browser needs no CORS (a gap in
  fauxchange.md). In development the Vite server proxies to the
  gateway (both inventories).

### 2. State

- **New:** a store in plain TypeScript with no state library (neither
  reference uses one: FE-OCOB "Stack", FE-OCS section 3). Components
  subscribe by key through React's `useSyncExternalStore`. The client
  and the store import nothing from React or the DOM, so they also run
  headless in Node for gate item 7.
- State is normalised and keyed by the instrument id of the XM4-03
  definitions; the id is opaque and never parsed (FE-OCOB "Avoid":
  string-parsed ids, one big store re-emitted whole).
- Rule "one update re-renders one row" (XM4-18; FE-OCOB "Avoid"): a
  message for instrument `i` notifies only subscribers of `i`, and a
  ladder row re-renders only when its props changed. **Amended (XM8):**
  the ladder shows a running total and bars against the largest visible
  level, so the bound, per market data update, is: a level change
  re-renders its row plus the rows
  behind it on its side; a change of the largest visible level re-renders
  every row drawn. Those are at most 40 where the ladder does not scroll.
  In the order book of the Trade screen each side scrolls through the whole
  book and draws only the rows its pane shows and a few more (4 past the
  edge at the best levels; 8 at each end once scrolled), so the bound does
  not grow with the depth of the book. Nothing else re-renders. A render count test holds both
  bounds. Sides are sorted arrays patched in place (FE-OCOB "Avoid":
  full re-sort per delta). **New:** the store applies every message on
  arrival; only the notification of views may be coalesced per frame.
- Stream state (FE-OCOB "Copy"): `disconnected` wins; a subscription is
  `syncing` until its snapshot is applied, then `live`. A delta with no
  snapshot, or with `seq <= last`, is dropped. A gap sets `syncing` and
  re-subscribes. The desired subscription set is replayed on every
  open. Reconnect backs off with jitter and a cap and never stops
  silently; staleness uses the server's declared heartbeat interval
  (FE-OCOB "Avoid").

### 3. Large lists

A list whose length grows with the instrument set is windowed: the
navigator (about 650 rows), an all-expiry chain, open orders (FE-OCS
sections 4 and 8: no virtualisation). **New:** the library is
`@tanstack/react-virtual`, with fixed row heights. A chain of one expiry
(about 40 strikes) needs no window. A side of the order book has one of its
own, by rank from the best level (`windowOf` in `Ladder.tsx`): the asks
scroll from their foot up, which the library does not do. A scrolled side is
held by the price of the first level shown, not by its rank (`Place`), so its
rows stay while levels come and go nearer the best. Tape and fill lists are
bounded (FE-OCOB, "Performance notes").

### 4. Charting

X-M4 charts three series on the simulated time axis: the index, the
mark of the selected instrument and the funding rate (XM4-18). Depth is
the ladder with cumulative bars in plain DOM (FE-OCOB "Stack"), not a
chart. **New:** no candles in X-M4, because bars must come from the tape
(FE-OCS "Avoid"); the library is uPlot behind one wrapper component.
Points append to a bounded buffer per series (FE-OCS "Avoid": full
reload per update).

### 5. Wire unit contract

- The wire carries integer ticks and lots, and published `Decimal`
  values as published (edge rule 5; ECON 2.1; ECON 2.2 rule 3).
- **New:** in JSON, every tick, lot, cash quantum, `Seq`, `u64` id and
  nanosecond time is a string of decimal digits: ticks are `u128` (ECON
  2.1) and a JSON number is exact only up to 2^53. A `Decimal` is its
  canonical decimal string. XM4-03 must adopt this.
- **New:** in TypeScript, integers are `bigint` under branded types
  (`Ticks`, `Lots`, `Quanta`), and a published decimal stays a branded
  string, shown as received.
- One conversion site (XM4-17; FE-OCOB "Copy"): a single `units` module
  turns ticks and lots into display text, and ticket text into ticks,
  by exact `bigint` scaling with the tick and lot of the instrument
  definition. An entry that is not a whole number of ticks is rejected.
- **New:** no `number` holds a price, a quantity or an amount. Lint bans
  `parseFloat`, `Number()` and `toFixed` outside the chart wrapper, where
  a `number` is geometry only: it is never shown as text and never sent.

### 6. Typed client

- Generated from one source (BE-OCOB issue 9; FE-OCOB, "Dependencies on
  the other repos": hand-written types drifted). **New:** the source is
  the Rust wire types of `xynthex-gateway`. A generator, chosen in
  XM4-14 under edge rule 1, emits a committed TypeScript file, and a
  test in that crate fails when it is stale: both Rust jobs catch drift.
- **New:** one decode module maps wire strings to domain types and fails
  loudly (FE-OCS "Take": adapter layer). Both sides test the same golden
  JSON vectors. The server hello carries a protocol version, and the
  client refuses a mismatch (FE-OCOB: no version negotiation).

### 7. Tests

- Unit and store tests: Vitest, with a fake WS client that has `emit()`
  and pure projection functions (FE-OCOB "Copy"; both inventories).
- Component tests: Vitest in jsdom with Testing Library (FE-OCOB
  "Stack"), including the render count test of decision 2.
- **New:** the browser test of gate item 7 uses Playwright on Chromium
  (neither reference has an end to end test). The book equality of
  item 7 runs headless in Node on the app's own client and store.

### 8. CI (**new**)

- Job `frontend:linux-x86_64`, stage `check`, tag `local`, required on
  every pipeline. Both existing jobs stay required and unchanged.
- It runs `make frontend-ci` in the pinned Node image: `npm ci`, format
  check, lint with zero warnings, typecheck, unit and component tests,
  build. From XM4-20 it also runs `make frontend-e2e` against `serve` on
  a paced R-M4 run, on loopback, with a pinned browser image.
- Cache: the npm download cache, keyed on `package-lock.json`.
  `make ci` and `make pre-push` do not change; an MR that touches
  `frontend/` also runs `make frontend-ci` locally.

### 9. Dependencies (**new**)

- Exact versions in `package.json` (no ranges) and the lockfile;
  registry releases only, no git or URL source (the analogue of vision
  4.8). Install scripts are off unless XM4-17 lists an exception.
- Nothing phones home: no analytics, telemetry or error reporting, and
  no font, script or style from a CDN (FE-OCOB loads Google Fonts). The
  application talks only to the origin that serves it (vision 9; plan
  1.2, gate item 8); the end to end test fails on any other request.
- Licences: the repository states only `license = "MIT"` for the
  workspace. The package is `private` and MIT; a bundled dependency
  needs a permissive licence, checked in review, with no automated gate.

### 10. Styling

Plain CSS: design tokens as custom properties on `:root` (FE-OCS
"Take") and one CSS module per component (FE-OCS "Avoid": one global
file). **New:** no CSS framework and no component library; native
elements, a system font stack and tabular figures. Missing data renders
a placeholder, never 0 (FE-OCOB "Copy"). Not decided: the visual
design, a light theme, a multi-pane workspace and a router; the selected
instrument must survive a reload (FE-OCS section 8).

### 11. Authentication

- D8 option (a) is assumed; XM4-01 closes it. A token declared in the
  run configuration maps to a declared account and, if granted, to the
  operator role. No identity service and no JWT (FE-OCOB gap table).
- **New:** the user pastes the token in a session gate; it lives in
  memory and `sessionStorage` only. REST sends it in `Authorization`;
  on WS it is the first client message, never a query parameter (FE-OCOB
  "Avoid"). It never enters a payload, a log, `diag/`, a record or the
  manifest (D8).
- **New:** watching sends no core input (D6). Order entry opens its
  session by an explicit action, because `SessionOpen` is taped and a
  closed tab cancels the session's orders (CORE 7.3).

## Alternatives considered

- **A separate repository (D10 option b).** Rejected by the owner: a
  protocol change would need two MRs, away from gate item 7.
- **A state library (Zustand, Redux Toolkit).** Adequate, but keyed
  subscriptions on a plain store need none. Zustand is the fallback.
- **KLineChart or Lightweight Charts.** FE-OCS uses KLineChart, for
  candles only; X-M4 charts plain series. Revisited with tape bars.
- **Hand-written types on both sides, or an OpenAPI document.** The
  first drifted (FE-OCOB). The second covers REST only, and its UI
  crate brought a vulnerable dependency into fauxchange (ADR 0001).
- **JSON numbers for ticks, or a decimal library.** Numbers lose
  precision above 2^53; the client only scales integers.
- **The token in the WS query string.** Both references do it; it puts
  a credential in a URL.
- **Tailwind (FE-OCOB), pnpm, `react-window`.** No need shown yet.

## Consequences

- ADR 0005: its last consequence should point to this ADR and say
  "X-M4" instead of "M1/M4" (ADR 0013).
- X-M4 plan: D10 is closed (owner, 2026-11-10). XM4-03 gains the string
  encoding of decision 5, the protocol version, the declared heartbeat
  interval and the WS authentication message. XM4-14 gains the type
  generator, its staleness test and the shared golden vectors. XM4-16
  gains the static file route. Gate item 7 should name its job and say
  that the book equality runs on the headless client.
- XM4-17 creates `frontend/`, the pins, the `units` and decode modules,
  the store and the lint bans. XM4-18 adds the windowed lists, the chart
  wrapper and the render count test. XM4-19 builds the ticket on the
  `units` parser and adds the explicit session action.
- CI: `.gitlab-ci.yml` gains the job in XM4-17 and the end to end step
  in XM4-20; `docs/ci.md` gains its row and the Node pin check; the
  `Makefile` gains `frontend-ci` and `frontend-e2e`. The frontend has
  evidence on Linux only and carries no cross-architecture claim.

## Follow-up (XM4-17)

Choices this ADR left open, made by XM4-17 (the MR states them too):

- **Node:** 26.13.0, pinned in `frontend/.nvmrc`, the `engines` field and
  the CI image `node:26.13.0-bookworm-slim`; `scripts/node-pin-check.sh`
  checks that the three agree.
- **Versions** (exact, lockfile committed): React 19.3.1, Vite 8.3.8 with
  `@vitejs/plugin-react` 6.3.0, Vitest 5.1.0 with jsdom 31.0.0 and Testing
  Library (React 16.3.3), `@tanstack/react-virtual` 3.14.26, ESLint
  10.14.0 with `typescript-eslint` 8.72.2 (`strictTypeChecked`) and
  `eslint-plugin-react-hooks` 7.1.1, Prettier 3.10.1. **TypeScript 6.0.3,
  not 7:** `typescript-eslint` 8.72.2 supports TypeScript below 6.1.
  uPlot is not installed yet: the chart wrapper is XM4-18's.
- **No router.** The selected instrument survives a reload as the URL
  fragment `#i=<id>` (decision 10), with no storage.
- **Two WS connections** (gateway.md 13.8.1): one for market data, one
  for the order session and account view, so a slow market data stream
  cannot close the order session.
- **The conversion site is enforced twice.** The lint bans of decision 5,
  widened after the !95 review: `parseFloat`, `parseInt`, `Number()`,
  unary plus, `.map(Number)`, `toFixed`, `toPrecision`,
  `toLocaleString` and `Intl`, everywhere except `src/units.ts` (which
  parses ids) and the chart wrapper (geometry). And a test that fails
  when a source file other than `src/units.ts` scales or formats
  numbers: `10n **`, `padStart`, `padEnd`, `mantissa`, `BigInt(`,
  `parseInt`, `parseFloat`, `toPrecision`, `toLocaleString`, `Intl.`,
  `.map(Number)`, and bigint division or remainder by a literal.
- **States are never shown live when they are not** (the !95 review):
  snapshot parts in order or a resync; an unwatched instrument `idle`
  with no book; a refused subscription `error` with the server's
  reason; a welcome from another `runId` resets the store; the
  reference stream has its own state; `runEnded` stops reconnecting
  and is shown; the last protocol fault (undecodable frame, stale
  stream, missing welcome) is kept and shown; the backoff resets only
  after 10 s of a healthy connection.
- **Typed client by hand until XM4-14.** `src/wire/messages.ts` and the
  golden vectors in `frontend/test/vectors/ws-market.json` follow
  gateway.md section 13; XM4-14 generates the types from the Rust wire
  types and decodes the same vectors in Rust (decision 6).
- **CI without make in the image:** the job runs
  `scripts/frontend-ci.sh`, the same script `make frontend-ci` runs, so
  nothing else is installed in the Node image.

## Follow-up (XM4-18)

- **uPlot 1.6.32** (MIT), behind the one wrapper `src/ui/chart/SeriesChart.tsx`,
  the only file where a value becomes a `number`, for geometry only: the
  y axis has no labels, and the values shown are the published strings.
  The time axis is labelled in UTC through `units.formatSimTime`, so
  simulated time never reads as local wall time. The wrapper appends new
  points instead of rebuilding the series, follows a resize, and draws
  nothing where no 2D canvas exists. Three series on the simulated time axis: the index, the
  selected instrument's mark, the perpetual's funding rate, each a
  bounded buffer of 2,000 points in the store.
- **Ladder bars and totals (amended in XM8).** Each bar is the level's
  own quantity against the largest visible level, computed in `bigint`
  as a CSS percentage, and a Total column shows the running total from
  the best level, as the design draws them. Both widen the re-render
  bound of plan row 18 to the one stated above: the rows behind a changed
  level on its side, or every visible row (at most 40) when the largest
  level changes.
- **The render count test** measures from the test side: each ladder
  row formats its price once per render and each chain row its strike,
  so the tests count those calls (a mocked `units` module), through
  `Ladder`, `Chain` and `App`; no test hook is in production code. `App`
  listens to the selected instrument's stream state (`state:<id>`), not
  to its book, and passes a stable `select`.
- **Time display** is exact: simulated time (ns since the epoch, UTC)
  and wall durations are formatted in `units.ts` with `bigint` only, no
  `Date`; wall lag is labelled and styled apart from simulated time.
- **Not shown in X-M4:** fixings and settlements (the store advances
  their counter); plan row 18 names index, marks and funding.
- **Values carry their state** (the !98 review): the reference panel
  shows the reference and instrument stream states and no value unless
  live; a chain side that is not live shows its state instead of
  values, and an instrument status other than Active shows beside the
  symbol and in the chain. The chain watches the set of its options and
  watches or unwatches only what changed; the user picks its expiry and
  can select a call or a put.
- **A refused batch subscription** (the replay after a reconnect) is
  retried one instrument at a time, or without the instrument the
  server names, so one unknown id does not fail a whole chain.


## Follow-up (XM4-19)

- **Explicit actions only.** The orders connection subscribes to the
  account view on its own (no core input, D6) and recovers missed reports
  after a session opens (S7); a session open, an order and a cancel are
  sent only from a user action. A lost connection ends the session and
  the client does not reopen it. One exception (the run change fix after
  1.2.15): a session the user opened and did not close, open when its
  run ended (or lost before that), is opened again in the next run when
  that run is live, with the same cancel on disconnect choice. The wish
  is kept, whatever the sockets do meanwhile (QA N45), until a session
  opens, the user closes it, another tab takes it over or the venue
  refuses it for good. Busy refusals are retried with backoff, never as
  a takeover; `SessionLimit` ends it after six retries. A Connect
  refused because the run was ending is such a wish too (QA N86): the
  first run seen live opens it. A reconnect into
  the same run still reopens nothing.
- **The ticket** turns text into ticks and lots with `units.parsePrice`
  and `units.parseQuantity` and sends nothing when the text is not a
  whole tick or lot. `ClOrdId`s count from 1 per session.
- **No P&L display** (gateway.md 13.8.4): positions in lots, and the
  collateral view's figures in the run's `cashDecimals` (`xyz` in the
  `xyzQuantum`), ordered by the view's own `seq`.
- **Reports** are applied once per `acctSeq`, live or replayed;
  rejections show their S1 name; edge rejects are kept apart (they have
  no `acctSeq`).
