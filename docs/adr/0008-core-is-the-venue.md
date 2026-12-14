# ADR 0008: the core is the venue (order lifecycle, clock, latency and admission)

Status: proposed (decided by Joaquin 2026-11-02, who accepted the consensus
recommendations of `docs/design/backlog-crosswalk.md` section 5; pending
consensus of COORDINATOR, REVIEWER-2 and REVIEWER). Closes crosswalk
decisions X1 and X3.

Amended 2026-11-10 by ADR 0014: the X3 option (b) revisit point is
taken. From X-M3 the core calls pure margin-rs functions synchronously,
only for the admission rule (ADR 0014 section 6) and for the liquidation
plan. margin-rs is a direct dependency of `xynthex-core`, in the core
set, with its version and configuration pinned in the manifest (CORE
10.2). The core stays the sole admitter. The text below is unchanged.

## Decision

- In a Xynthex run the core is the venue. It owns:
  - matching and the causal order lifecycle (CORE 2, 8.3);
  - the simulated clock and the book clock (CORE 3);
  - latency (CORE 5.3, 5.4);
  - the tape (CORE 10).
- The market-maker-rs backtester (market-maker-rs#80, #82, #84) stays a
  historical backtester for real data. When it models same-instant order
  or latency, it uses the rules of CORE 2.2 and 5.4 by reference; it does
  not keep a second definition of them. Turning it into an adapter over
  the core (crosswalk X1 option b) may be evaluated after X-M2.
- The core is the sole admitter, and admission stays deterministic and
  taped (ECON 11.2, CORE 8.3):
  - for X-M2, admission uses the ECON 11 module inside the core;
  - calling pure margin-rs functions synchronously from the core
    (crosswalk X3 option b) stays open for X-M3. It was not chosen for
    X-M2 for scope reasons only, because margin-rs had no crate yet. If
    chosen, the margin-rs version and configuration are pinned in the
    manifest (CORE 10.2), and the code meets CORE 2.4 and vision 4.8.
- Agent-side pre-checks (margin-rs#3, market-maker-rs#89, #101) may be
  stricter than admission and never replace it. An agent that wants a
  pre-check exact to the venue calls the same implementation as
  admission, never a copy of its rules.

## Consequences

- There are two simulation paths with different scopes. A result from the
  market-maker-rs backtester is not a Xynthex result, and the reverse holds
  too; any comparison states which path produced each number.
- CORE 2.2 (same-instant order) and CORE 5.4 (decision to core input) are
  the single reference for tie-break and latency. Changing them is a CORE
  amendment, and the market-maker-rs backtester follows it.
- A rejection by an agent's own pre-check is an agent decision and is not
  taped as an admission result; only the core's admission is.
- Revisit points: X1 option b after X-M2; X3 option b in the X-M3 design
  (taken by ADR 0014, 2026-11-10).
