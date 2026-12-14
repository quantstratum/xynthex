# ADR 0002: cash settlement against an index TWAP, European options

Status: proposed (decided by Joaquin 2026-11-01; pending consensus of
COORDINATOR, REVIEWER-2 and REVIEWER). Closes vision question Q1.

## Decision

- Dated futures and options settle in cash at expiry.
- Settlement price: TWAP of the index (vision 4.6) over a declared window
  before expiry (default 30 minutes, configurable per run).
- Options are European with automatic exercise, strictly in the money at the
  settlement price A_T (the index TWAP): call if A_T > K, put if A_T < K.
  Payoff max(A_T - K, 0) or max(K - A_T, 0) times the contract size, in
  USDC. No early exercise, no
  physical delivery.
- Expiry time of day is declared per run (default 08:00 UTC on the simulated
  clock). TWAP sampling interval and window boundaries are declared and
  deterministic.

## Consequences

- No American pricing or early-exercise logic in v1. Black-76 on the forward
  (OptionStratLib black_76, pricing/black_76.rs:108-120, European vanilla
  only, no averaging history) is the conventional, approximate model for
  marks and IV; it is not an exact pricer of a TWAP-settled payoff. M1 must
  define the mark forward on the same settlement variable, F_A = E[A_T],
  including TWAP observations already fixed once the window has started. IV goes
  through OptionStratLib's BS solver on the b = 0 path (dividend_yield = r,
  which requires r >= 0), or a native Black-76 IV added upstream; both carry
  the f64 determinism caveat (INV-B).
- Payoff identity (exact): call payoff minus put payoff = contract size x
  (A_T - K). Price parity: C - P = D x (F_A - K) under the declared numeraire
  and financing convention (ADR 0004).
- Settlement depends on the index definition; its manipulability is a
  declared run choice (vision 4.6).
- Physical delivery and American options are possible later extensions.
