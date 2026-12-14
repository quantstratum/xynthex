# ADR 0010: shared definitions have one home (contracts, metrics, volatility surfaces)

Status: proposed (decided by Joaquin 2026-11-02, who accepted the consensus
recommendations of `docs/design/backlog-crosswalk.md` section 5; pending
consensus of COORDINATOR, REVIEWER-2 and REVIEWER). Closes crosswalk
decisions X4, X9 and X10.

## Decision

The principle of crosswalk section 4 applies: where Xynthex and a sibling
crate need the same definition, it has one home, and the other side maps
to it with an adapter instead of keeping a second formula
(market-maker-rs#93, "no divergent copies").

- **Contract vocabulary (X4).** ECON 3, 10 and 12 are the source for
  Xynthex instruments, units and cashflows. market-maker-rs maps its
  contract types to them (market-maker-rs#78, #93). A shared contract
  crate is extracted once two consumers exist, market-maker-rs and
  arbitrage-rs, as market-maker-rs#78 itself proposes.
- **Metrics (X9).** Metric definitions live in one public module in
  market-maker-rs (market-maker-rs#92). margin-rs, arbitrage-rs and the
  Xynthex X-M5 evaluation reuse it, and Xynthex does not define its own.
- **Volatility surfaces (X10).** Surfaces over expiries, SVI and
  static-arbitrage checks live in OptionStratLib (vision 5; upstream item
  U-3, new issue N-OS2). market-maker-rs#96 consumes them instead of
  building a surface under its `options` module.

## Consequences

- A difference between a sibling crate and ECON on a contract unit or a
  cashflow is a bug in the adapter. ECON wins for Xynthex instruments.
- X-M5 depends on the market-maker-rs#92 module. Metrics that Xynthex
  needs and the module lacks are added there.
- ~~The X-M3 `book` volatility source (ECON 6.6) depends on N-OS2 in
  OptionStratLib.~~ Superseded by the amendment below.
- The shared contract crate is a later extraction with its own issue. Until
  then, ECON is the reference and each crate keeps an adapter.

## Amendment (XM3-05, 2026-11-10)

The X10 bullet conflicted with ECON 8.3 requirement 1, which keeps
OptionStratLib pricing out of the core, and with ADR 0013, which keeps
venue functions (marks among them) in Xynthex unless an adopted function
meets the core rules. The `book` mark volatility is a venue function: it
feeds collateral and therefore admission (ECON 8.1).

- **Mark surface.** The per-strike IV, its smoothing, the interpolation in
  total variance and the static-arbitrage checks that turn option mids
  into the exchange mark are Xynthex's: the solver in `xynthex-kernels`
  (CORE 8.5), the surface in `xynthex-core` (ECON 6.6). Decision D10 of
  `docs/plan/x-m3.md`, option (b).
- **Analytics surface.** Surfaces over expiries, SVI fitting and their
  checks for agents and analytics stay in OptionStratLib (N-OS2), and
  market-maker-rs#96 consumes them, as X10 decided.
- **No divergent copy.** The two do not define the same thing: the mark
  surface is a venue rule with its own convention (the TWAP IV of ECON
  6.7, linear total variance on the listed grid), the analytics surface
  is a model of the market. OptionStratLib is the test oracle of the core
  IV (ECON 6.6.7), so a difference in the shared part, the Black-76 IV,
  is caught by a test.
- **Consequence.** XM3-09 does not depend on an N-OS2 release.

## Note (XM5-03, 2026-11-14): venue metrics

Decision D9 of `docs/plan/x-m5.md`, option (a), accepted.

- **Participant metrics** (PnL decomposition, adverse selection, fill
  ratio) are defined in the market-maker-rs metrics module
  (market-maker-rs#92). What Xynthex needs and 0.7.1 lacks is the XM5-12
  scope, `docs/design/metrics.md` section 7.1.
- **The parity edge** stays in arbitrage-rs.
- **Xynthex keeps sampling rules only**: the sampling, eligibility and
  aggregation of the parity metric across chains, and the adapter from
  the tape to the shared records (`docs/design/metrics.md`). These are
  venue rules over the tape, not a second formula.
