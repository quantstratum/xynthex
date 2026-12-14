# ADR 0011: two RL environments with one space specification

Status: proposed (decided by Joaquin 2026-11-02, who accepted the consensus
recommendation of `docs/design/backlog-crosswalk.md` section 5; pending
consensus of COORDINATOR, REVIEWER-2 and REVIEWER). Closes crosswalk
decision X8.

## Decision

- Two RL environments exist, with different scopes:
  - the market-maker-rs environment is single-agent over the
    market-maker-rs backtester (market-maker-rs#83, #99);
  - the Xynthex environment is multi-agent, in lockstep (CORE 4.2), in
    X-M5.
- Both share the observation and action space specification of
  market-maker-rs M4-01 (market-maker-rs#99, extended for an external
  environment by market-maker-rs#326). Each computes its reward from
  its own accounting (amended by ADR 0016 sections 6 and 11).
- Both respect the tessera-rl phase 2 rule.
- market-maker-rs#113 evaluates the Xynthex environment.

## Consequences

- A policy trained in one environment is not evidence about the other.
  Any transfer claim states the environment it was trained in and the
  one it was evaluated in.
- Changes to the shared space specification go through market-maker-rs#99
  and apply to both environments.
- Registering the Xynthex environment from outside tessera-rl depends on
  N-TR1 (Python registration for third-party environments).
