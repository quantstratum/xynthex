# ADR 0001: fauxchange is a reference, not a dependency

Status: proposed (decided by Joaquin 2026-11-01; pending consensus of
COORDINATOR, REVIEWER-2 and REVIEWER).

## Context

fauxchange (origin/main ab0eb51) is an options exchange-in-a-box:
option-chain-orderbook with sequencer, FIX 4.4 on IronFix, REST/WS, seeded
streams, venue clock, record/replay tape, positions, fees and PnL. The facts
that decide against building Xynthex on it (INV-A, MR !3, REVIEWER review):

1. Options only at the type level: `Symbol` parses only
   `UNDERLYING-YYYYMMDD-STRIKE-STYLE` (src/exchange/symbol.rs:1-8,123),
   `Instrument` requires strike and call/put (instrument.rs:41-54), and
   `Symbol` keys every order command and route (envelope.rs:728-760,
   state.rs:2595-2600). Spot, futures and perps do not fit without a redesign.
2. Concurrency model: one tokio actor per underlying, with arrival-order
   sequencing of concurrent submissions (microstructure/ingress.rs:30-38),
   against the single deterministic sequencer of vision 4.1.
3. Not reusable as an instrument-agnostic lightweight library as is (it
   does publish a lib, and the actor and `AppState` are public): `rng` is
   `pub(crate)` (lib.rs:242), the actor is bound to `VenueCommand`
   (actor.rs:548), and axum/sqlx/jsonwebtoken/argon2 are mandatory (no
   feature flags). In addition, the crates.io 0.4.0 build pulls `zip` 8.6
   (via `utoipa-swagger-ui`), affected by RUSTSEC-2026-0367/0368/0369; the
   repo fixes it only through `[patch.crates-io]` on a vendored
   `utoipa-swagger-ui` (Cargo.toml:571-583, CHANGELOG.md:14-15,59).
4. Its v1.0 roadmap freezes REST, FIX, journal and config
   (docs/ROADMAP.md:255-267), which would constrain Xynthex's design.
5. Missing for Xynthex: settlement and exercise, margin, funding, balances.

## Decision

Xynthex does not depend on fauxchange and does not extend it. fauxchange is
used as a design reference. When a piece is useful (simulated clock,
per-agent seeded RNG streams, journal and replay tape, FIX gateway on
IronFix), it may be copied into Xynthex or, preferably, upstream into the
base repos, noting the fauxchange source commit; it may also be
reimplemented. fauxchange is never a dependency (amended 2026-11-01 by
Joaquin: "si necesitamos piezas de fauxchange se pueden copiar, pero no usar
como dependencia").

## Consequences

- No coupling between the two projects' roadmaps and version lines.
- Some duplicated effort, limited to small pieces.
- Upstream issues go to OrderBook-rs, Option-Chain-OrderBook, IronFix and
  others, not to fauxchange.
- Upstream prerequisites, not done yet: OrderBook-rs has a `Clock` trait and
  `sequencer/`, but Xynthex needs a settable clock (`ManualClock`) routed to
  `OrderStateTracker`. Option-Chain-OrderBook leaves keep a wall-clock
  tracker that `set_clock` does not reach (book.rs:509-518), and one shared
  `StubClock` across ~640 leaves makes timestamps depend on call order.
- fauxchange stays untouched by Xynthex work.
