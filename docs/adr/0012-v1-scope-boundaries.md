# ADR 0012: v1 scope boundaries stay; extensions live in the sibling crates

Status: proposed (decided by Joaquin 2026-11-02, who accepted the consensus
recommendations of `docs/design/backlog-crosswalk.md` section 5; pending
consensus of COORDINATOR, REVIEWER-2 and REVIEWER). Closes crosswalk
decisions X5, X7, X11 and X13.

## Decision

Backlog issues that support features outside Xynthex v1 are compatible
with Xynthex: the sibling crates keep those features for real-venue
work, and Xynthex does not adopt them in v1.

- **Inverse contracts (X5).** ADR 0003 stands, so Xynthex v1 is linear
  only. The sibling crates may support inverse contracts for real venues
  (market-maker-rs#78, #93; arbitrage-rs#13, low priority).
- **Real L3 data (X7).** Real data serves market-maker-rs research and
  calibration only (market-maker-rs#76, #77, #87, #90). Xynthex consumes
  the declared parameters that come out of it (ADR 0006). A historical or
  replayed fundamental and flow source in Xynthex would need a new ADR.
- **Cross-venue legs (X11).** Xynthex v1 is one venue. Multi-leg plans
  within the venue are in scope (the ADR 0004 relation set). Cross-venue
  legs, budgets and clocks stay in arbitrage-rs for real venues
  (arbitrage-rs#4, #9).
- **Delivery and non-European settlement (X13).** ADR 0002 stands, so
  Xynthex v1 settles in cash, European, at the index TWAP. The libraries
  keep physical delivery and other exercise styles for real-venue work
  (market-maker-rs#94, #97).

## Consequences

- None of these features is an X-M2 or X-M3 blocker.
- Changing any of these boundaries amends ADR 0002, 0003 or 0006, or the
  vision, with its own decision and review.
- An issue that needs one of these features in Xynthex states that
  amendment as a hard dependency.
