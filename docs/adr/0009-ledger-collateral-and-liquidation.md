# ADR 0009: ledger of record, collateral, margin rounding and the liquidation proposal

Status: proposed (decided by Joaquin 2026-11-02, who accepted the consensus
recommendations of `docs/design/backlog-crosswalk.md` section 5; the
rounding rule follows REVIEWER note n1; pending consensus of
COORDINATOR, REVIEWER-2 and REVIEWER). Closes crosswalk decisions X2
and X6.

Amended 2026-11-10 by ADR 0014:

- The section "Liquidation (X6)" below is superseded by ADR 0014. It
  was a starting proposal; ADR 0014 decides the execution (X6 option
  a, in core sub-step 2.9), the insurance fund, auto-deleveraging and
  the spot sale, and keeps the fund and the loss allocation in the core
  ledger, not in margin-rs.
- X2 stays (a): the core ledger is authoritative. The X-M3 revisit of
  option (b) is closed with that result.
- The section "Margin rounding" stays in force for `linear-im/1` and
  the per-position rule of ECON 11.2. The portfolio rule of ADR 0014
  rounds once per account (ECON 2.2 rule 7).

The text below is unchanged.

## Decision

### Ledger of record (X2)

- In a Xynthex run the core ledger (ECON 10) is authoritative: the
  zero-sum journal, positions, fees and the CCP account.
- margin-rs reads the core's `CollateralView` (ECON 11.1). It never writes
  balances in a Xynthex run.
- The margin-rs ledger (margin-rs#2) is the backtest and participant ledger
  for runs outside Xynthex.
- Embedding a margin-rs ledger crate in the core (crosswalk X2 option b)
  is revisited for X-M3. It requires CORE 2.4, the ECON 10 zero-sum
  journal and a release before merge (vision 4.8).

### Margin rounding

- Initial and maintenance margin are computed **per position** from exact
  values. Each one is rounded **up, once**, to the cash quantum `c_q`
  (ECON 2.1, default `1e-6` USDC).
- An account's `im` and `mm` are the exact sums of the rounded
  per-position values.
- The rule covers every position the M2 rule margins (ECON 11.2):
  - futures and perpetuals: `im_rate * |Qc| * M * mark` and
    `mm_rate * |Qc| * M * mark`, each rounded up;
  - short options: `im` rounded up from its exact value. ECON 11.2 fixes
    `mm` at 75 % of `im`; this rule pins that it applies to the exact
    `im`, rounded up on its own (never 75 % of the rounded `im`).
- It is the rounding of margin-rs `linear-im/1` (`RuleId` `linear-im`,
  version 1, built by `TieredLinearIm::linear_v1`; margin-rs#17: "each
  position rounded up once to the USDC scale; totals are exact sums"). That
  rule therefore matches Xynthex exactly at the default rates. A run with
  other rates is a different rule, with its own identifier. The rule was
  first named `xynthex-linear-im/1`; the rename (margin-rs#25) does not
  change its semantics.
- ECON 2.2 gains this as rule 6, and ECON 11.2 refers to it (amended
  together with this ADR).

Rounding up never understates a requirement. Rounding per position, rather
than per account, keeps every breakdown auditable and equal across
implementations, because the sum of rounded parts is exact.

### Liquidation (X6)

Superseded by ADR 0014 (2026-11-10). Kept as the record of the X-M2
position and of the starting proposal.

- There is no liquidation in X-M2. A `Default` account may only reduce
  risk, and the CCP carries any shortfall (ECON 11.2).
- For X-M3 the starting proposal is the following split of
  responsibilities:
  - the core owns the trigger (from the collateral view of sub-step 2.8),
    the account state and the cancellation of the account's resting
    orders;
  - margin-rs owns the liquidation plan (what to close, in what order,
    size limits) and how the plan executes against real book liquidity.
- The proposed execution is **privileged-immediate** (crosswalk X6 option
  a): a core sub-step after 2.8 submits the margin-rs plan as orders at `t`,
  with no latency, crossing the book as it stands.
- The policy "liquidation does not race the account's own orders" is
  proposed, not decided. Under it, the account's resting orders are
  cancelled first, in the same input.
- A liquidator agent driven by margin-rs, whose orders carry latency like
  any agent's (option b), stays the alternative.
- In both options:
  - partial fills are allowed, and unfilled size stays open;
  - the residual deficit stays in `debt` and in the CCP shortfall (ECON
    11.2) until the insurance fund and loss allocation (N-MG2, with
    margin-rs#7, M3-04) cover it.

## Consequences

- margin-rs consumes `CollateralView` and never becomes a second ledger
  inside a Xynthex run. A divergence between the two is a bug in the
  adapter, not a second truth.
- `linear-im/1` stays valid as published. If Xynthex later pins a
  different rounding, that is a new version of the rule on both sides.
- The X-M3 DES-CORE amendment for liquidation must also update CORE 2.2
  rule 2 and the property "samples see the books before `t`", because the
  liquidation sub-step changes books outside class 3.
- Any margin-rs code that runs in the core meets CORE 2.4 (integers or
  `libm` only, no `HashMap`) and vision 4.8 (released before merge).
