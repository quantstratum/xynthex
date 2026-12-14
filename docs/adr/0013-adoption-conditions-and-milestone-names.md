# ADR 0013: conditions for adopting sibling-crate code as a venue function, and milestone names

Status: proposed (decided by Joaquin 2026-11-02, who accepted the consensus
recommendations of `docs/design/backlog-crosswalk.md` section 5; pending
consensus of COORDINATOR, REVIEWER-2 and REVIEWER). Closes crosswalk
decisions X12 and X14.

## Decision

### Adoption conditions (X14)

A venue function sourced from a sibling crate (matching order,
randomness, ledger, admission, funding or marks) is compatible with
Xynthex only if it meets the rule that governs that function in the core:

| Function | Rule it must meet | Examples of issues it binds |
|---|---|---|
| Same-instant order and tie-break | CORE 2.2 | market-maker-rs#80 |
| Randomness | CORE 6 (one seeded stream per agent) | market-maker-rs#82 (own RNG) |
| Ledger | ECON 10 (zero-sum journal) | margin-rs#2 |
| Admission | ECON 11.2 | margin-rs#3 |
| Funding | ECON 15 (the venue's funding) | arbitrage-rs#3 |
| Marks | ECON 2.2 rule 3: marks are published values, never overwritten | margin-rs#4 (stress) |

In addition, any such code meets CORE 2.4 (integers or `libm` only, no
`HashMap`) and vision 4.8 (released before merge). Every adoption issue
states these as acceptance criteria.

### Milestone names (X12)

Cross-references prefix milestones by their source:

- `BL-M0` to `BL-M5` for the backlog milestones of the sibling crates;
- `X-M1` to `X-M5` for the Xynthex milestones.

## Consequences

- A sibling crate keeps its own conventions for its own use: a
  participant-side funding estimate (arbitrage-rs M3-06) or a stress
  scenario over its own copy of marks. Only adoption as a venue function
  is bound by this table.
- A reviewer of an adoption issue checks the table row by row. A missing
  criterion blocks the adoption, not the sibling crate's own work.
- Bare `M2` in a cross-repository document is ambiguous and should be
  replaced by `BL-M2` or `X-M2`.
