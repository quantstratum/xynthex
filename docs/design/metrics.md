# DES-METRICS: the standard metrics

Status: proposed (XM5-03). Closes decision D9 of `docs/plan/x-m5.md`.

Inputs:

- vision section 6 (the standard metrics);
- `docs/plan/x-m5.md` section 6.3 (what this document must fix) and gate
  item 4;
- ADR 0010 (one home for shared definitions) and the note this slice adds
  to it;
- ECON 4 (index), 5 and 6 (marks), 9 (settlement and exercise), 10.2
  (journal), 10.3 (positions and PnL), 10.4 (fees), 11.4 (liquidation),
  14 (event order), 15 (funding);
- the X-M2 plan section 6.1 (parity metrics) and
  `crates/xynthex-scenarios/src/gate.rs`, which implements its sampling;
- market-maker-rs 0.10, module `backtest::evaluation` (read only).

## 1. Where each definition lives (D9, option (a))

| Part | Home | Xynthex keeps |
|---|---|---|
| Participant metrics: PnL decomposition, adverse selection, fill ratio | market-maker-rs, module `backtest::evaluation` (market-maker-rs#92) | the adapter from the tape to its records, the sampling rules of this document |
| Parity edge (reversal and conversion, net of fees) | arbitrage-rs | nothing; the adapter calls it |
| Parity sampling, eligibility, applicability and counts | Xynthex, `xynthex-metrics` (today `gate.rs`) | the rules of section 6 |

A formula of sections 3 to 5 is written here so that XM5-12 can add it to
market-maker-rs and XM5-13 can test the adapter against it. Once XM5-12 is
released, the market-maker-rs definition is the reference, and a
difference between it and this document is a bug in one of them, fixed in
market-maker-rs (ADR 0010, "no divergent copies").

## 2. Common rules

**Inputs.** Every metric is computed from the run directory alone: the
output tape (`outputs.xt`), its journal frames (kind 2, ECON 10.2), the
input tape (`inputs.xt`, for the account and quantity of each `New`
command, section 5) and
the manifest. No metric reads core state, agent state or wall-clock time.
`FillRecord` is not taped (`posting.rs:93`); fills are read from the fill
outputs and their journal entries. A results file computed twice from the
same run directory is equal byte for byte.

**Episode window.** A metric covers the closed window `[t_s, t_e]`: by
default the first and the last input of the run; for a lockstep episode,
the episode bounds of DES-LOCK. The window is recorded in the results
file.

**Opening position.** At `t_s` a lane starts at the account's balance at
that instant, the spot endowment included: `X_start` for the position and
`m_start` for the reference price in force at `t_s`. A window that starts
at the first input starts at the endowment.

**Accounts.** Metrics are computed for participant accounts only. `CCP`,
`FEES`, `EXTERNAL` and `INSURANCE` (ECON 10.1) have no metrics; they enter
only through the flows they book to a participant.

**Time.** Instants are `SimTime` in nanoseconds (CORE 3). No metric
truncates them; two events with the same `SimTime` keep the order of
ECON 14 as written on the tape.

**Units.** Money is USDC. Quantity is the contract quantity
`Qc * M = Q * lot * M` (ECON 10.3), in units of XYZ for spot, futures and
perps, and in XYZ of underlying for options. A per unit figure is USDC per
unit of `Qc * M`.

**Arithmetic and rounding.** Every metric is computed in exact `Decimal`
from integer ticks, lots, quanta and published values. A sum or product
that would round is an error, as in market-maker-rs (`Inexact`). A mean
or a ratio is the unrounded quotient of the `Decimal` division of
rust_decimal, which is deterministic. Reported values are rounded half to
even to 6 decimals, as the X-M2 plan 6.1. The results file stores the
exact value and the reported value; comparisons in gates use the exact
value.

**Breakdown.** Every metric is reported per `(account, instrument)` lane
and per account over its lanes. Maps are ordered by account id and
instrument id. Means over a group are recomputed from the group's sums,
never averaged from the lanes' means.

**Reference price of a lane.** The mark in force for an instrument is:

| Kind | Reference price |
|---|---|
| Spot | the index `I_t` (ECON 4), the price equity uses for XYZ (ECON 10.3) |
| Future, perp | the published mark (ECON 5) |
| Option | the published option mark (ECON 6.5) |

**Mark at fill.** The tape schema does not change. The mark in force at
a fill, `m_f`, is the last `Mark` output of the instrument (the last
`Index` output for spot) before the fill in tape order. Tape order is the
order of ECON 14, so within one `SimTime` it decides which mark a fill
saw. Futures, perps and options publish a seed `Mark` at listing
(`venue.rs:491`), so a fill of those kinds with no earlier mark in the run
has no `m_f` and the run is refused. For spot, before the first `Index`
output the reference price is the spot seed `Mark` published at listing
(`reference.rs:1483`, the initial index); `m_start` of a spot lane is
defined the same way.

## 3. PnL decomposition (spread, inventory, hedge, funding)

### 3.1 Lanes and roles

A lane is one `(account, instrument)`. The manifest declares, per agent,
the role of each instrument it trades: `quoted` or `hedge`. An instrument
the manifest does not name is `quoted`. The role is a reporting label;
the formulas of a lane do not depend on it.

### 3.2 Components of a lane

With `s = +1` for a buy and `-1` for a sell, `x = Qc * M` the contract
quantity of a fill, `p` its price in USDC per unit, `m_f` the mark in force
at the fill, and `m_i` the reference prices of the lane in time order:

```text
spread       = sum over fills of s * x * (m_f - p)
inventory    = sum over intervals of X_i * (m_i - m_(i-1))
fees         = sum of Fee entries minus sum of Rebate entries
funding      = sum of Funding entries, received positive
transfers    = the Adl edge (section 3.3)
rounding     = journal amount minus exact amount of settlement and
               exercise steps
net          = spread + inventory - fees + funding + transfers + rounding
```

`X_i` is the lane's contract position over the interval ending at `m_i`;
`X_1` is `X_start` and `m_0` is `m_start`. A `Funding` entry belongs to
the lane of `FundingRecord.instrument` (`funding.rs:58`).
The sampling instants of `inventory` are every published reference price
of the lane in the window, plus `t_e`, plus the settlement instant of
section 3.3. A fill at `t` changes the position after the move up to `t`
and before the next one.

### 3.3 Flows that are not book fills

- **Settlement and exercise (ECON 9).** At expiry `T` the lane takes one
  last reference price, the settlement price for a future and the payoff
  per unit for an option, and the position becomes zero with no fill. The
  move from the last mark to that price is `inventory`. This price may
  equal the `m_H` of a fill in section 4. The closing step takes the
  journal amount of the settlement or exercise cash; its difference to the
  exact value goes to `rounding`, at most half a quantum per settled lane.
  The exact value is `X * price - basis` for a future
  (`ledger/mod.rs:1341-1349`) and `X * price` for an option.
- **Liquidation fills (ECON 11.4).** They are fills of the account, with
  the usual causes; they enter `spread` and `inventory` as any fill and
  are also counted apart, as `liquidation_spread`, inside `spread`. The
  counterparty of a liquidation fill is a participant like any other and
  is measured.
- **Auto-deleveraging.** An `Adl` close is a position change without a
  book trade (`AdlClose`, `outputs.rs:349`). Its edge is computed from the
  gross cash of the `AdlClose` output (`outputs.rs:361`):
  `cash + s * x * m_f`, with `m_f` the mark in force; it goes to
  `transfers`. The journal `Adl` entry is not used for the edge: it books
  that cash less the released basis (`ledger/mod.rs:1234`). An `Adl` close
  adds nothing to `rounding`.
- **Account level flows.** The `Adl` top up and `InsuranceDraw` are booked
  with `Refs::Account`, not to an instrument. They go on one account line,
  `account_transfers`, outside the lanes, and enter the account totals
  only.
- **Endowments.** Not PnL; they set the opening position (section 2).

### 3.4 Hedge

`hedge` of an account is the sum of `net` over its `hedge` lanes; the
other components are reported over its `quoted` lanes. So the four
components of vision 6 are:

- `spread`: `spread` of the quoted lanes;
- `inventory`: `inventory` of the quoted lanes;
- `hedge`: `net` of the hedge lanes, with its own six components
  reported;
- `funding`: `funding` of the quoted lanes.

Fees, transfers and rounding of the quoted lanes, and the account line
`account_transfers`, are reported as their own lines, not folded into
another component.

### 3.5 Reconciliation and residual

Per lane, the ledger side is computed exactly:

```text
ledger_net = cash flows of the lane in the journal
           + (X_end * m_end - basis_end)
           - (X_start * m_start - basis_start)
```

with the cash flows of every cause the lane books (spot cash, premium,
`Realise`, fees, rebates, funding, exercise, settlement, `Adl`). For a
future or perp lane, `X * m - basis` is the exact `upnl` at each end, so
a lane with `X_start != 0` subtracts its opening `upnl`. The basis is
rebuilt by the ECON 10.3 rule, `apply_to_position`
(`ledger/mod.rs:1525`), from the first fill of the run, not of the
window, since the journal books only realised cash for those lanes. The
rebuild also applies the release of each `Adl` close by the same
proportional rule (`ledger/mod.rs:1206-1219`), so a partly closed
counterparty keeps a reduced basis. For
example, a long of 1 bought at 100 before `t_s`, with `m_start = 105`
and `m_end = 110` and no flow in the window, gives
`ledger_net = (110 - 100) - (105 - 100) = 5`. For spot lanes the basis
terms are zero. Option lanes have a basis in the ledger, but it is not
subtracted: their premium cash legs are in the journal. Nothing is
rounded.

The residual `ledger_net - net` is stated per lane, and per account with
`account_transfers` on both sides. It must be exactly zero for a lane with
no settlement or exercise and for the account line. For a lane with
settlement or exercise, the gate checks that `|rounding|` is at most half
a quantum per settled lane, not that it is zero. Gate item 4
fails on any other non zero residual.

The ledger's own equity (ECON 10.3) rounds `upnl` half to even per lane.
Its difference to the exact value is reported per account; it is at most
half a quantum per open derivative lane plus half a quantum for the XYZ
balance, and
the gate checks that bound.

## 4. Adverse selection

**Definition.** For a fill at `t_f` and a horizon `H`, `m_H` is the first
reference price of the lane at or after `t_f + H`, the last of any tied at
that instant, and at most `D_max` late:

```text
signed markout   = s * (m_H - p)           per unit
realized spread  = 2 * (-s) * (p - m_H)    per unit
effective spread = 2 * (-s) * (p - m_f)    per unit
price impact     = 2 * (-s) * (m_H - m_f)  per unit
```

These are the market-maker-rs 0.10 definitions, unchanged. Adverse
selection, the vision 6 figure, is `price impact`; the other three are
reported with it.

**Reference price.** The lane's reference price of section 2, the same
series that `inventory` uses. For options this is the option mark, not the
index.

**Sampling.** The horizons `H` and the delay `D_max` are declared in the
manifest, in `SimTime` nanoseconds, `H > 0`. Default horizons: 1 s, 10 s,
60 s; default `D_max`: the lane's reference price interval (the mark
interval, or `option_mark_interval` for options). A horizon below the
lane's `option_mark_interval` is refused for option lanes. At expiry the
settlement price or payoff at `T` may be `m_H` (section 3.3).

**Eligibility.** A fill is measured when its `m_H` exists within `D_max`.
Otherwise it is excluded and counted, and an earlier price is never used.
Fills after `t_e - H` are excluded the same way. Fills of liquidation
orders and `Adl` closes are not measured.

**Aggregation.** Means are weighted by `x` over the measured fills.
Reported per lane and per account, each for all fills, buys, sells, maker
fills and taker fills (the aggressor side of ECON 10.3). With no measured
fill, the value is absent, not zero.

## 5. Fill ratio

**Inputs.** The order outputs of CORE 5.2 and 8.3 (accepted, replaced,
cancelled, rejected, filled), the fills, and the `New` input of
`inputs.xt`, which carries the account and the quantity
(`orders.rs:66-76`). An `Accepted` output is joined to its `New` input by
input sequence number.

**Order.** An order is one order id. A replace that keeps the id
(CORE 8.3) is the same order; a rejected replace changes nothing, except
`ReplaceReject::Book`, which ends the order as `Cancelled(ReplaceRejected)`.

**Offered quantity of an order.** Its accepted quantity plus every
increase by an accepted replace, where the increase is the new open
quantity minus the open quantity before the replace, when positive. A
decrease does not lower it.

```text
order fill ratio    = orders with at least one fill / accepted orders
quantity fill ratio = filled Qc * M / offered Qc * M
```

The quantity ratio is in `Qc * M`, so it is summed over the lanes of an
account in one unit.

**Eligibility.** Orders accepted in the window. Orders rejected at
admission are not in the denominator and are counted apart. Any terminal
cancel (by the agent, by self trade prevention, at expiry, or a
`ReplaceRejected`) ends the order; its filled part counts. Orders still
resting at `t_e` count with their fills so far, and their number is
reported. Liquidation orders are excluded and counted apart.

**Breakdown.** Per lane and per account, for all orders, resting orders
(that rested at least once) and orders that never rested. Unit: ratio;
absent when the denominator is zero.

## 6. Market efficiency: parity deviation

The X-M2 plan 6.1 applies to every option chain of the X-M3 set, one
chain per expiry `T`, each with its own `T`, `W_twap` and forward `F_A`.

- **Sampling.** Per chain, every collateral view instant with
  `t_0 + W_warm <= t < T - W_twap`, as X-M2 6.1. A chain listed after
  `t_0` starts at its listing instant plus `W_warm`.
- **Deviation, dispersion, eligible strikes, runs.** As X-M2 6.1, per
  chain and strike.
- **Records.** The adapter reads, per view: the `Level` deltas of the
  chain's books with their quantities, the `Forward` output, the
  `Collateral` view, the listed fee schedules, and `D(t, T)` computed from
  the manifest rate `r` by the core `Decimal` exponential.
- **Executable edge and applicable view.** The edge is the arbitrage-rs
  relation for that chain. The future leg is the dated future of the same
  expiry. This generalises the X-M2 6.1 condition: the scenario manifest
  declares the arbitrageur account and its package IM per chain. A chain
  with no dated future or no declared arbitrageur has no applicable views;
  its deviation and dispersion are still reported, and it cannot be a
  gated chain.
- **Aggregation across expiries.** None is averaged. The run reports, per
  chain, the counts of X-M2 6.1 and its largest `|d_K|` and dispersion;
  over chains, the largest of each, the sum of out of bound views and the
  longest out of bound run. A gate over parity names its chains and
  applies X-M2 6.2 to each.
- **Units.** USDC per 1 XYZ before the multiplier, as X-M2 6.1; the
  bound `tau` is in USDC per package (`gate.rs:21`).

XM5-13 moves this code from `gate.rs` to `xynthex-metrics` and must give the
R-M2 short figures unchanged.

**Chains in `results.xr` (XM5-16b).** Every chain of a run has one parity
frame, by expiry. A chain's forward is the `Mark` forward of its own
options. R-M2 has one chain, gated, with its arbitrageur. In the R-FULL
family the chains come from the `Listed` outputs of the grid, one per
option expiry, with the call and put of each listed strike and the dated
future of that expiry. `W_warm` is the run's declared `warm_up`: a chain
listed at `t_0` starts where the measurement does, and a chain listed
later starts at its listing plus `warm_up`. `W` is the settlement window
of the chain's options. The parameters of X-M2 6.1 are the R-M2 ones,
with the parity arbitrageur's `tau` and package. Only the parity
arbitrageur's chain (the second future's expiry at the first listing) has
a declared arbitrageur, so it is the only gated chain; R-M3 and the
library scenarios have none, and their frames carry deviation and
dispersion with no applicable view. A strike is sampled from its own
listing instant on, so a strike a refresh lists joins the counts only
then; the gated chain keeps only the strikes of the arbitrageur's first
listing, the ones it trades. A strike enters a frame at its first sampled
view, so a chain the run never samples has a frame with no strike.

**`q_min` covers one package per leg (XM6-06, X-M6 plan D11,
xynthex#1).** arbitrage-rs `evaluate_parity` marks a direction
unavailable when a top of book holds fewer contracts than one package
(REVIEWER on arbitrage-rs#20, n2), while X-M2 6.1 calls a view
applicable when each top holds `q_min`. With `q_min` below one package a
view can be applicable with no executable edge, which weakens the
parity gate. The rule XM6-18 applies:

- One package on leg `L` (the call, the put and the future of the chain)
  is `n_L = package / (M_L * lot_L)` lots, with `package` the
  arbitrageur's XYZ per package (`GateParams::package`), `M_L` the
  contract size and `lot_L` the lot of the leg. `n_L` must be a whole
  number.
- `q_min` is declared per leg kind, one value for the two option legs
  and one for the future leg, in lots: `GateParams.q_min_option` and
  `GateParams.q_min_future` (`crates/xynthex-metrics/src/parity.rs`).
  They are code constants, not manifest fields (`rm2::gate_params`, the
  R-FULL `parity_chains`). One constructor in `xynthex-metrics`,
  `GateParams::checked`, returns a typed error
  (`GateParamsError::QMinBelowPackage { leg, q_min, n_l }`, or
  `PackageNotWhole { leg }` when `n_L` is not whole; `n_L` is the
  rounded quotient, and `n_L * M_L * lot_L` must give the package back
  exactly, as arbitrage-rs does). A chain that is not gated has no
  applicable views and is not checked.
- Where it runs. R-M2: `rm2::checked_gate_params` before the run; the
  run itself and `rm2::parity_chain` take the constants as they pass the
  check (they panic otherwise), and `rm2::parity_chains` returns the
  error, so `run_steps` returns `RunFileError::Gate`. A lockstep R-M2
  run checks only in `run_steps`, after the run. R-FULL: the check
  runs in `rfull::parity_chains`, on the chains read from the replayed
  tape after the run, and `run_steps` returns `RunFileError::Gate`.
- The package that governs `n_L` is the gate package of 1 XYZ
  (`GateParams::package`). The relation arbitrageur's 0.1 XYZ package is
  not gated (coordinator decision).
- Values. Before XM6-18 `GateParams` set `q_min: Lots(1)` for R-M2 and
  the R-FULL family, below one package. With `package` 1 XYZ, options at
  `M = 0.1` and futures at `M = 0.01`, both with lot 1, one package is
  10 option lots and 100 future lots; XM6-18 sets those values.
- What moves: `q_min` is not in the run files, so no input, scenario or
  output hash moves. The parity figures computed after the run do: the
  applicable view counts and everything counted over applicable views
  (out of bound views and runs, the gate verdict of X-M2 6.2), and so the
  `results.xr` length and hash of every run with a gated chain. No
  committed registry entry moves with XM6-18: the 5 scenario entries
  have no gated chain, and the 64 training entries have a gated frame
  with no sampled strike.
- What moved at XM6-18:
  - R-M2 short `results.xr` (`tests/metrics.rs`, `GOLDEN_RESULTS`):
    97 757 bytes both, blake3 `964afa49...a454` to `54a15dce...4dda`.
    Applicable views 2083 to 1637 (strike 98: 577 to 439, 99: 537 to
    431, 100: 452 to 360, 101: 340 to 271, 102: 177 to 136); out of
    bound views 0 both, longest not applicable stretch 549 both.
  - R-FULL gated chain (`RFullConfig::seconds(1, 5)`): applicable views
    136 to 0, longest not applicable stretch 23 to 160, `results.xr`
    blake3 `8c695f8c...` to `ed9bda5f...`. The R-FULL option makers
    quote `Lots(1)` and the linear makers `Lots(10)`, a tenth of a
    package, so no top of a gated R-FULL chain holds one package. With
    today's maker sizes the X-M2 6.2 `n_app` condition cannot pass on a
    gated R-FULL chain; no verdict evaluates R-FULL today, and the maker
    sizes are not changed (coordinator decision).

## 7. Coverage in market-maker-rs 0.7.1 and the XM5-12 scope

This section records the 0.7.1 baseline that XM5-12 extended; the
workspace depends on market-maker-rs 0.10.

What 0.7.1 gives, in `backtest::evaluation`: records `Mark`,
`ExecutedFill` and `FundingPayment` with millisecond timestamps; the
attribution `spread capture + inventory - quote fees - base fees` with
`reconcile` against ledger totals; one optional hedge lane with funding
(`with_hedge`); fill quality (signed markout, realized and effective
spread, price impact) at declared horizons with a maximum mark delay,
by buys and sells; fills, volume, inventory statistics, drawdown;
`check_contract`, which admits spot and linear futures or perps with
`M = 1` (quantity is a free `Decimal`); `check_lane`, which refuses a
mark at or below zero (`attribution.rs:150`), where this document refuses
only a negative mark. Windows are half open, `[start, end)`, against the
closed `[t_s, t_e]` of section 2; the adapter passes `t_e + 1 ns`. A window
starts flat (`evaluation/mod.rs:88`). Its header states that it covers
linear spot style positions.

| Metric | Spot | Perp and future | Option |
|---|---|---|---|
| spread, inventory, fees | covered | covered for `M = 1`; no settlement | not covered (`check_contract` refuses) |
| funding | not applicable | only on the hedge lane | not applicable |
| hedge | one hedge lane | one hedge lane | not covered |
| transfers (liquidation, `Adl`, insurance) | not covered | not covered | not covered |
| residual against the ledger | covered over the quoted and hedge lanes (`reconcile_lanes`) | as spot | not covered |
| window not starting flat | not covered (`evaluation/mod.rs:88`) | not covered | not covered |
| adverse selection | covered, ms time | covered for `M = 1`, ms time | not covered |
| maker and taker split | not covered | not covered | not covered |
| fill ratio | not covered | not covered | not covered |
| parity | not in scope (arbitrage-rs) | | |

### 7.1 XM5-12 scope (the issue to file in market-maker-rs)

To be filed with the owner's authorization; not filed by this slice.

1. **Time unit.** Timestamps as a generic ordered `u64` instant with a
   declared unit, or nanoseconds. Millisecond truncation would merge
   distinct `SimTime` instants and change the mark in force.
2. **Contract multiplier.** Accept a multiplier `M`, so quantity is
   `Qc * M` and `check_contract` admits linear contracts with `M != 1`.
3. **Options.** Admit option lanes valued linearly at the option mark;
   premium as fill cash; no base fees. A mark of zero is admitted (ECON
   6.5 publishes 0, and an out of the money payoff is 0); only a negative
   mark is refused. 0.7.1 refuses a mark at or below zero
   (`attribution.rs:150`), so `check_lane` changes.
4. **Expiry.** A settlement record per lane: a last reference price
   (settlement price or payoff per unit) at which the position goes to
   zero with no fill, its move booked to inventory, the journal amount
   taken and its rounding reported.
5. **Funding on any lane.** `FundingPayment` on the quoted lane, not only
   on the hedge.
6. **Many lanes.** An account with any number of lanes, each with a role
   (`quoted` or `hedge`), totals per role and per account, and
   reconciliation per lane.
7. **Opening position.** A window that does not start flat: an opening
   position and price per lane (section 2), today unsupported
   (`evaluation/mod.rs:88`).
8. **Transfers.** A position record for closes that are not fills (the
   `Adl` close) and its edge, and an account level record for flows
   outside the lanes (`Adl` top up, insurance draw), inside `net` and the
   reconciliation.
9. **Liquidity flag.** Maker or taker on `ExecutedFill`, and the fill
   quality split by it; a flag that excludes a fill from fill quality
   (liquidation).
10. **Fill ratio.** An order record (id, accepted quantity, accepted
    replaces, end state, liquidation flag) and the two ratios of
    section 5, with the counts.
11. **Metric ids and definitions.** New `MetricId`s for funding,
    transfers, rounding, the two fill ratios, the residual; their
    `MetricDefinition` rows.
12. **Fixtures (a request).** One fixture per new metric with hand
    computed values (XM5-12 row), including a perp with `M != 1`, an
    option to expiry, a funding instant and an `Adl` close.

Items 1, 2 and 6 are needed by every Xynthex lane, and item 7 by every
spot lane with an endowment and every lockstep episode after the first.
Without items 3 and 4, the option lanes
and expiry cannot be decomposed; without item 10, fill ratio has no home
and D9 (a) cannot hold.

## 8. Plan amendment after merge

Section 5 reads the input tape and the owner records. So the XM5-13
criterion becomes "journal, output tape and input tape" in place of the
journal and output tape alone. XM5-13 amends the row in
`docs/plan/x-m5.md`.

## 9. Implementation notes (XM5-13)

- **Journal.** The journal is read from the journal frames of each input
  (CORE 10.2), not from `Posting` outputs: settlement, exercise, funding
  and endowment entries have no `Posting` output, and a `Posting` output
  repeats a journal entry. An entry belongs to the first input at or
  after its seq, as the tape writer places it (`run_files.rs`), so the
  endowments of seq 0 belong to the first input.
- **Output values.** The adapter takes the run as steps: each input with
  its outputs and its journal entries (`xynthex_metrics::tape::Step`). The
  output encoding of `xynthex-scenarios::stable` has no decoder yet, so the
  R-M2 short test takes the inputs and the journal from the run directory
  and the output values from a replay of those inputs, and checks that
  their encoding is the tape's (whose hash the directory replay checked
  against `output_hash`). The production path, run directory to
  `results.xr`, is XM5-09b's (`xynthex_registry::results_of`), on the same
  replay.
- **Window.** The window is the whole run, and the opening position of a
  lane is its endowment. Under D2 (a) an episode is a run, so a lockstep
  episode also starts at its endowment; a window that starts inside a run
  is not used.
- **Agent records.** Parity executions per strike are the arbitrageur's
  records, not the tape's. They are not in `results.xr`, which must be
  recomputable from a replay byte for byte; the gate verdict takes them
  apart.
- **Orders reduced and then filled.** The adapter records the decreases
  of the accepted replaces (`replace_decrease`), and market-maker-rs 0.9
  checks that an order ending filled was filled for exactly its fillable
  quantity, `accepted + increases - decreases`. Such an order ends filled;
  the offered quantity of section 5 is unchanged, as a decrease does not
  lower it. Their number is still reported per lane as
  `reduced_then_filled`, now for information only; it is in `ended
  filled`. The per role and account totals do not carry the counter; it
  is the sum over their lanes. Fixed upstream in market-maker-rs 0.9
  (market-maker-rs#332); market-maker-rs 0.8 refused such an order, and
  the adapter recorded it as cancelled.
- **Tape order within one instant.** The adapter passes a `LaneSequence`
  in tape record order (mark `i` is `2i + 1`, a fill or transfer after `b`
  marks of its instrument is `2b`, the settlement mark is last), so the
  marks, fills and transfers of one instant follow the venue order of
  section 2. `liquidation_spread` takes the last mark before the fill in
  the same order, so that it stays a part of `spread`. The number of
  fills and transfers at the instant of a mark that follows them is still
  reported per lane as `tape_order`, now for information only. Fixed
  upstream in market-maker-rs 0.9 (market-maker-rs#333); market-maker-rs
  0.8 applied the marks of an instant first.
- **Settlement price as `m_H`.** It is the last reference price of every
  lane of the expiring instrument, flat or not, so the two sides of a
  fill are measured alike.
- **Liquidation orders.** They have no `New` input: each is recorded at
  its first fill, for its open quantity then, with the liquidation flag,
  so `liquidation_orders` counts them apart. One that never fills has no
  account and is not counted.
- **Exactness.** Every product and sum is computed on the mantissas and
  fails with `Inexact` when it would round or overflow; quanta and lots
  use checked integer arithmetic.
- **Funding lanes.** A funding entry names its instant only. The
  account's journal entries of one funding instant are matched, in
  order, to the account's flows in the `FundingRecord`s of that instant
  in record order, each flow rounded half to even to the cash quantum as
  the ledger books it; a flow that rounds to zero has no entry and is
  skipped. Each entry goes to the lane of its flow's instrument. An entry
  with no flow left to match, or whose amount is not its flow's rounded
  amount, is refused (`AmbiguousFunding`); so is an account with no flow
  at an instant with several records (XM5-18).

### 9.1 Not yet implemented, with owner

None. XM5-18 closed the last row, the funding of an account with flows
on two instruments at one instant (3.2, "Funding"; section 9,
"Funding lanes"). XM5-16b closed the other rows of XM5-13:

- **Fill quality per account.** Per horizon, over all the account's
  lanes, the means recomputed from the sums of its lanes (section 2,
  "Breakdown"). The sums of each lane are checked to give the
  market-maker-rs lane figures exactly, so the account rows use its
  definitions.
- **Fill ratio by resting and never rested orders.** An order rested
  when it is open at the end of a step in which it was accepted or
  replaced. Per lane and per account over its lanes. The two parts of a
  lane must add up to its orders, or the run is refused (`RestingSplit`).
- **`D_max` per lane.** The lane's reference price interval: the index
  interval for spot, the mark interval for futures and perps,
  `option_mark_interval` for options, read from the run's reference
  parameters (`results_of`). A horizon below `option_mark_interval` on an
  option lane is refused (`HorizonBelowOptionMarkInterval`). So an R-M2
  run with `option_mark_interval` 2 s is refused by `results_of` with the
  default 1 s horizon, until the manifest declares its horizons.
- **Ledger equity rounding.** Per account: per open derivative lane, its
  `upnl` (`X * M * m_end - basis`, or `X * M * m_end` for an option) and
  the XYZ balance at the index, each rounded half to even to the cash
  quantum, rounded minus exact, summed; with its bound (section 3.5) and
  the number of open derivative lanes. An open lane with no reference
  price is refused (`NoClosingPrice`). This is a reported figure only:
  the reconstruction is not compared with the ledger's own equity, which
  no output publishes per lane (the `Collateral` view carries the
  account's equity as one total, already rounded), so the bound holds by
  construction and the gate does not take it as evidence about the
  ledger.
- **More than one chain.** One parity frame per chain with its expiry,
  the R-FULL family included (section 6), in schema 2 of section 10. The
  R-M2 results golden moved once, with the schema.

`results::read` reads a whole results file of schema 2 back, every frame
decoded to its end and every reported value checked against its exact
value's rounding; `results::read_accounts` gives the account figures of
the training scores from it. The training scores (`account.net`,
`account.ledger_net`) are unchanged.

## 10. The results file layout (`results.xr`, schema 2)

Frames as a tape frame (CORE 10.1): `u32` length, `u16` kind, payload,
`u32` CRC32C, each payload in `xenc/1`. `results_hash` is BLAKE3 of the
whole file. Every metric `v` is written as `dec(v)`: the exact `Decimal`,
then the reported value rounded half to even to 6 decimals. `opt(v)` is a
flag byte, then `dec(v)` when present. A count is `u64`, a length `u32`.

| Kind | Payload |
|---|---|
| 1, header (once, first) | `u16` schema version (2); string, the `xynthex-metrics` version; `t_s`, `t_e` (`SimTime`); `u32` accounts; `u32` parity chains |
| 2, account (one per account, by account id) | the account id; `u32` lanes, then each lane; the totals of the quoted, hedge and all lanes, each `u64` lanes, attribution, `u64` fills, orders; `dec` account transfers; `dec` net; `dec` ledger net; `u32` lanes, then each lane's `dec` net and `dec` position residual; `dec` quoted, hedge and account residuals; `u32` horizons, then each the account's fill quality: `u64` horizon, five sides, `u64` flagged; orders of the resting and of the never rested orders over all lanes; `dec` equity rounding, `dec` its bound, `u64` open derivative lanes |
| 3, parity (one per chain, after the accounts, by ascending expiry) | `SimTime` expiry; `bool` gated (a dated future and a declared arbitrageur); `u32` strikes, then each: `dec` strike, `u64` sampled, eligible, applicable, out of bound, longest run, longest not applicable, `dec` largest `|d_K|`; then `dec` largest dispersion |

A lane: the instrument id; `u8` role (0 quoted, 1 hedge); attribution;
`dec` liquidation spread; `dec` ledger net, `dec` ledger position;
`u64` fills; `dec` volume; orders; orders of its resting and of its never
rested orders; `u64` rejected, reduced then filled
(section 9: those orders are in `ended cancelled`, not `ended filled`),
tape order; `u32` horizons, then each: `u64` horizon, `u64` delay (the
lane's `D_max`), five sides (all, buys, sells, maker, taker), `u64`
flagged.

Schema 1 (XM5-13) had no resting split, no account fill quality, no
equity rounding, a `bool` for at most one parity frame and no expiry in
it; the reader reads schema 2 only.

Metric ids (XM5-09b, the training score of plan 6.1): `account.net` is
the `dec` net of an account's kind 2 frame and `account.ledger_net` its
`dec` ledger net.

The role totals of kind 2 carry no `reduced then filled` or `tape order`
count; each is the sum over the lanes.

Attribution: `dec` spread capture, transfer edge, inventory, quote fees,
base fees, funding, settlement rounding, net. Orders: `u64` orders,
filled orders, accepted replaces, ended filled, cancelled, expired, open,
liquidation orders; `dec` offered and filled quantity; `opt` the ratio by
count and by quantity. A side: `u64` fills, measured, excluded; `dec`
measured volume; `opt` signed markout, realized spread, effective spread,
price impact.
