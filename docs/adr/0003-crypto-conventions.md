# ADR 0003: crypto conventions, 24/7, linear USDC-settled contracts

Status: proposed (decided by Joaquin 2026-11-01; pending consensus of
COORDINATOR, REVIEWER-2 and REVIEWER). Closes vision question Q2.

## Decision

- The market runs 24/7 on the simulated clock: no sessions, holidays or
  closing auctions.
- All contracts are linear and margined, quoted and settled in USDC; PnL is
  in USDC. Inverse (coin-margined) contracts are a later extension.
- Contract size (multiplier) is declared per instrument.
- Time to expiry is ACT/365 Fixed on the simulated clock: simulated ms /
  (365 * 86400 * 1000), counting elapsed ms (29 February included) over a
  fixed denominator, no ACT/ACT adjustment, for determinism.
- The USDC rate r and the carry q used in pricing and margin are run
  parameters, even where the forward is implied from the market.
- Perpetual funding is paid periodically (default every 8 hours,
  configurable) from the premium of the perp mark over the index, to
  positions open at the funding instant. The formula (premium sampling,
  interest component, cap) is defined in M1.
- Futures PnL settlement mode (continuous mark to market or periodic
  settlement) is declared in M1 for v1.

## Consequences

- One collateral currency simplifies the ledger and margin in M2 and M3.
- Inverse contracts would need non-linear payoff and collateral handling.
