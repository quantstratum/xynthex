# ADR 0004: options on spot (Deribit style) in v1

Status: proposed (decided by Joaquin 2026-11-01; pending consensus of
COORDINATOR, REVIEWER-2 and REVIEWER). Closes vision question Q3.

## Decision

- Options in v1 are written on the spot index, not on a dated future.
- Every listed futures expiry coincides with an option expiry, and both
  settle on the same index TWAP A_T (ADR 0002); that future is the exact
  hedge of the option's settlement variable.
- Exchange mark forward (used for marks, margin and liquidation, vision 4.6),
  declared and independent of option mids, per expiry:
  1. mid of the same-expiry future when listed;
  2. otherwise interpolation (not extrapolation) of the carry curve between
     listed futures;
  3. otherwise (including expiries beyond the last future) index plus
     declared carry (run parameter, ADR 0003). This terminal forward is an
     approximation of F_A = E[A_T], not equal to it; M1 defines the
     adjustment (ADR 0002).
  A forward implied from option put-call parity is never used for exchange
  marks, because it would let the quoting MM define its own mark; agents may
  use it in their own pricing.
- Strategy pricing: the forward is a parameter of each agent.

## Consequences

- Arbitrage set (arbitrage-rs): TWAP-consistent put-call parity against the
  same-expiry future (exact payoff identity); spot plus carry versus that
  parity as an approximate basis trade, not an exact arbitrage; option versus
  synthetic future, futures cash and carry, perp basis versus
  funding, calendar and box spreads.
- Delta hedging can use spot, the perp or futures; the hedge choice is a
  strategy parameter.
- Options on futures (CME style) are a later extension.
