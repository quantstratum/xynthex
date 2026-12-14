# ADR 0005: Rust core, React and TypeScript frontend over WebSocket

Status: proposed (decided by Joaquin 2026-11-01; pending consensus of
COORDINATOR, REVIEWER-2 and REVIEWER). Closes vision question Q4.

## Decision

- Core (sequencer, books, ledger, margin, agents, gateway): Rust, consuming
  the existing crates.
- Frontend: React with TypeScript, built from scratch, talking to the
  gateway over WebSocket (streaming) and REST (commands, queries).
- Research and RL bindings: Python through tessera-rl.

## Consequences

- The frontend stays outside the deterministic core; it is an external
  participant through the gateway (vision 4.2, 4.4).
- Frontend framework details (state, charting, build tooling) are decided in
  M1/M4 design.
