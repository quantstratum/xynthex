# ADR 0006: exogenous fundamental by default, feedback as a run option

Status: accepted with ADR 0017 (X-M6, XM6-03, which applies it: the live
process and the linear impact feedback term). Decided by Joaquin
2026-11-01. Closes vision question Q5.

## Decision

- By default the fundamental price process is exogenous: order flow does
  not move it.
- A run may enable feedback from order flow to the fundamental (for example
  a price-impact term); this is a declared run parameter recorded in the
  manifest.
- The information model is part of the manifest: which agents observe the
  fundamental, with what latency and noise (informed traders).

## Consequences

- Every run records whether feedback is enabled.
- With an exogenous fundamental, studies of information aggregation and of
  convergence of the books to the fundamental are valid; they must not
  attribute discovery or endogeneity of the fundamental to the model.
- Claims about feedback or endogenous price impact require feedback mode and
  a declared method; enabling feedback alone does not demonstrate discovery.
- The fundamental process must run live on the simulated clock (INV-B:
  OptionChain-Simulator today precomputes paths). ADR 0017: the internal
  `xynthex-kernels` process already does, and is the live process of X-M6.
