# ADR 0014: liquidation, insurance fund, auto-deleveraging and the portfolio margin rule

Status: accepted. D4 and D5 of `docs/plan/x-m3.md` section 7 were decided
by Joaquin on 2026-11-10, as were O1 (the liquidation sells the
account's XYZ) and O2 (the ADL price cap), taken on the review of this
ADR. D1, D2, D3 and D6 were accepted on 2026-11-10, with the consensus
recorded in !54 (independent review, accepted by the owner). This is the
design slice XM3-04. It closes plan decisions D1 to D6, replaces the
"starting proposal" of ADR 0009 (liquidation, X6) and takes the X3
option b revisit point of ADR 0008. A choice marked **(new)** is
introduced by this ADR and is what the reviewers decide; every other
statement cites its source.

Amended 2026-11-18 by XM6-06 (X-M6 plan D12, xynthex#2): the order in
which the plan closes positions is a run parameter, `liq.order`
(section 4.1 below). The default is the order the plan has today, so
no golden moves.

Amended 2026-12-22 by feat/liquidation-impact: the live market (the
`serve` presets `seconds`, `short` and `continuous`) runs with
liquidation and the insurance fund on (section 4.2 below).

Amended 2026-12-23 by fix/n33-n37-liquidation (QA N33 to N35): an
option's slippage allowance has a floor (section 3), a pass that can
close nothing keeps the account's risk reducing orders (section 4), a
view that finds an account in liquidation `Healthy` tapes the end
(section 2), and the live target leaves a cushion over maintenance
(section 4.2).

Amended 2027-01-01 by fix/p70-slippage (QA P70): the live market's
slippage cap is 1 % on spot, the futures and the perpetual, and stays at
5 % on options, through a cap of their own, `liq.option_max_slippage`
(section 4.2, "The slippage cap"). The default of 5 % for all, and every
run recorded before, stay.

Amended 2027-01-02 by fix/p70-large (QA P70): the cap stays at a fixed
1 %, and what it leaves with 24 M USDC or more of positions at the edge of
their margin is a known limit (section 4.2, "The known limit"). No value
changes.

Amended 2027-01-01 by fix/p71-bankrupt-wait (QA P71): in the live market
an account with positions stays at most 30 s with a shortfall, and the
fund is shared by the shortfalls it does not cover together (section
5.1). Without `liq.bankrupt_wait`, the value of every run recorded
before, sections 4 and 5 stand as they are.

## Decision

### 1. The plan decisions and the owner decisions

| Id | Decision | Status | Alternative and reason |
|---|---|---|---|
| D1 | Privileged-immediate execution: a core sub-step 2.9, after 2.8, submits the plan at `t` with no latency (crosswalk X6 option a; ADR 0009) | proposed | a liquidator agent with latency (X6 b): the closeout would depend on an agent's tier and latency model, and the deficit would grow while it waits |
| D2 | The account's resting orders are cancelled first, in the same input (ADR 0009; margin-rs `src/liquidation.rs` stage 1) | proposed | leaving them: the plan would race the account's own orders and self-trade prevention would decide the closeout |
| D3 | X2 (a): the core ledger stays authoritative (ADR 0009). X3 (b): the core calls pure margin-rs functions synchronously, only for the rule of D4 and for the plan; margin-rs is a direct dependency of `xynthex-core`, in the core set (CORE 10.2) | proposed | embedding the margin-rs ledger (X2 b): it has no CCP, FEES, EXTERNAL or INSURANCE accounts (crosswalk, margin-rs#2). A separate adapter crate: one more crate for no isolation, since the code runs in `core.apply` either way |
| D4 | The admission rule is portfolio margin from margin-rs, with its own `RuleId` and version (section 6). Fallback: the figure is computed and reported, admission stays on ECON 11.2, recorded as a deferral | decided by Joaquin, 2026-11-10 | |
| D5 | `INSURANCE` is funded by a declared endowment at `t_0` (ECON 10.5). When it is exhausted, the shortfall is allocated by auto-deleveraging (ADL), not by a socialised loss | decided by Joaquin, 2026-11-10 | |
| D6 | XYZ stays at zero collateral for admission and margin in v1 (ECON 11.1) | proposed | a declared haircut: it needs a stale-price policy, and nothing in the X-M3 gate needs it |
| O1 | The XYZ of an account in liquidation is sold in the spot book by the liquidation, as one more position of the plan. The bankruptcy test counts unsold XYZ; the value it uses, `I_t` less the slippage cap, is a choice of this ADR (section 4, **new**) | decided by Joaquin, 2026-11-10 | |
| O2 | `adl.max_shift` defaults to 0.10 and is declarable per run. The part of the shortfall above the cap stays in `debt` and in the CCP shortfall (section 5) | decided by Joaquin, 2026-11-10 | |

### 2. Trigger, states and end

- The trigger reads only the collateral view of sub-step 2.8 at `t` (ADR
  0009). An account is **due** **(new)** when its 2.8 view has
  `state != Healthy`, that is `collateral < mm` or `cash_usdc < 0` or
  `equity < 0` (ECON 11.1), and it has work: an open futures, perp or
  option position, at least one spot lot of XYZ (O1), a resting order, or
  `debt > 0` while `INSURANCE` is positive. Equality is healthy:
  `collateral == mm` does not trigger (ECON 11.1; margin-rs
  `src/maintenance.rs`).
- `Healthy`, `ReduceOnly` and `Default` keep the meaning and the
  transitions of ECON 11.1 and 11.2. The account gains one flag,
  `in_liquidation` **(new)**, set when it is first due and carried in
  the view. The state recomputed after a mandatory debit (ECON 11.1)
  never triggers by itself: the next 2.8 view does. `ReduceOnly` is
  therefore the state of an account between a breach and that view.
- A liquidation ends, and the flag clears, when a view is `Healthy`
  again, or when the account holds no futures, perp or option position
  and less than one spot lot of XYZ after the draw or the ADL of
  sections 4 and 5. Otherwise the account stays in liquidation and is
  due again at the next 2.8 view: unfilled size stays open (ADR 0009).
  Each pass ends with one taped outcome **(new)**: `Recovered`, `Open`,
  `ClosedCovered`, `ClosedByAdl`, `Uncovered` or `PlanUnavailable`.
  `PlanUnavailable` (XM3-11a) ends a pass of an account with an option
  position while the margin-rs release in use has no option plan: after
  the spot sale nothing is sent, no draw is made, and the account stays
  in liquidation, due again at the next view; it is not `Fatal`.
- **The end is taped (amended, QA N35).** An account in liquidation that
  a 2.8 view finds `Healthy` leaves it with `Ended { Recovered }` and no
  `Started`, in `AccountId` order and before the due list of the same
  view; an earmark it had is released first. It used to leave with no
  output, so every edge kept the last `Open`. `Open` and
  `PlanUnavailable` do not end a liquidation (`Outcome::ends`): the
  edges report them as a liquidation still `started`, with that outcome.
- **No escalation (new).** A solvent account (`equity >= 0`) that is
  below `mm` and faces an empty book stays `Open`, with one outcome per
  mark instant. This is accepted. It is self-limiting: if its equity
  falls until the shortfall exceeds the fund, `Y > 0` and ADL closes it
  (section 5). A pass limit would be a second, arbitrary trigger.

### 3. Sub-step 2.9 and the CORE 2.2 amendment

CORE 2.2 gains this row **(new)**:

| Class | Sub | Events | DES-ECON |
|---|---|---|---|
| 2 System | 9 | liquidation: cancel the resting orders of every due account; then, for each due account in `AccountId` order: the spot sale, the margin-rs plan with no latency, insurance draw, auto-deleveraging (ADR 0014) | 11; 14 |

- One core input per instant with at least one due account (rule 5). It
  carries no payload: the due set is core state. Sub-step 2.8 emits a
  `LiquidationDue` output and the driver pushes `(t, 2, 9)`, which is
  greater than the key being dispatched (rule 7). It is the first class
  2 event scheduled from an output and not from the configuration
  **(new)**.
- Plan orders are privileged **(new)**: they skip rate limits, the
  pre-trade check and the price band (CORE 8.3 steps 2, 3 and the band
  of step 5), carry no `ClOrdId` and no latency, and are IOC limits of
  the account with origin `Liquidation`. They stay on the tick and lot
  grid. Makers fill and are reported exactly as for a class 3 taker
  (CORE 8.3 outputs 1 to 6).
- **Marks and the slippage cap (new).** Marks are damped, not immune:
  future and perp marks read the book's impact mid through an EMA
  (half-life 5 min) and a clamp of 5 % and 3 % of `I_t`; option marks
  are model marks; the spot mark is `I_t`, which reads the spot book
  only under `index.source = spot_book` (ECON 4, 5). So no plan or spot
  order trades beyond `liq.max_slippage` from the mark (`I_t` for
  spot), a declared value in `[0, 1)`, default 0.05: levels beyond it
  are not offered to the plan, and their size stays open.
- **The allowance of an option (amended, QA N33).** An option's mark can
  be zero or a fraction of a tick, and a share of it then allows no
  price: a worthless short was never bought back, whatever its book
  offered. On an option the allowance is the largest of
  `liq.max_slippage` times the mark, 0.1 % of `I_t` and two ticks; a buy
  goes up to the mark plus it, a sell down to the mark less it and never
  below one tick (`liquidation::slippage_cap`). It stays small on
  purpose: another account of the same user may rest the far ask that
  the insurance fund ends up paying. Futures, the perpetual and spot are
  unchanged.

CORE 2.2 rule 2 reads today:

> - Outside class 3, a book changes only in sub-step 2.6, and there only
>   for the instruments of expiry `T`, after their last fixing (2.2) and
>   their last mark (2.3).
> - Every class 2 sample at `t` therefore sees the books produced by the
>   events with time `< t`.
> - A position "open at the funding instant" (ADR 0003) is the position
>   after every event with time `< t_f`.

Amended text:

> - Outside class 3, a book changes only in two sub-steps: in 2.6, and
>   there only for the instruments of expiry `T`, after their last
>   fixing (2.2) and their last mark (2.3); and in 2.9 (ADR 0014), which
>   runs after every sample, mark, funding, settlement, listing and
>   view of the same `t`.
> - Every class 2 sample at `t` (sub-steps 2.1 to 2.8) therefore sees
>   the books produced by the events with time `< t`, the 2.9 inputs of
>   earlier instants among them.
> - A position "open at the funding instant" (ADR 0003) is the position
>   after every event with time `< t_f`. A liquidation at `t_f` runs
>   after the funding of `t_f`.

Rule 4 reads "Collateral views (2.8) come last, so they reflect the
marks, funding and settlement of the same `t`." It becomes: "Collateral
views (2.8) come after them, so they reflect the marks, funding and
settlement of the same `t`. Liquidation (2.9) comes last and reads only
those views." Rule 5 gains "sub-step 2.9 processes accounts in
`AccountId` order". The property "samples see the books before `t`"
keeps its name and holds as amended. ECON 14 mirrors both changes.

### 4. One input, the plan interface and the insurance fund

**Phase 1 (new).** The resting orders of every due account are
cancelled, by `AccountId`, `InstrumentId`, then `OrderId`, with cancel
reason `Liquidation`. No due account can then be a maker of another's
plan orders. **Phase 2.** Each due account `L` gets one pass, in
`AccountId` order:

*Amended (QA N33): a futile pass cancels nothing that reduces risk.*
Under a rule whose views already cancel a stressed account's risk
increasing orders (`xynthex-m2/3` and later), an account whose pass can
close nothing keeps its resting orders and its reduce only triggers. A
pass can close nothing when no `Active` position has an opposite level
within its slippage cap, no spot bid reaches the sale's limit, and the
residual would neither draw on the fund nor run ADL. Cancelling them at
every mark kept the account from closing by itself for as long as the
book was empty. Such an account can be the maker of another due
account's order: that only reduces its own position.

1. **Reassess (new).** The view of `L` is recomputed from the ledger at
   that moment, with the marks of `t`: earlier passes may have changed
   it. If it is `Healthy`, the outcome is `Recovered` and the pass ends.
2. **Spot sale (O1).** The core generates this order itself; it is not
   part of N-MG2 **(new)**: XYZ earns no margin credit (D6), so selling
   it first raises collateral and closes no hedge. If `L` holds XYZ and
   the spot book is `Active`, the core sends one IOC sell, limit
   `I_t * (1 - liq.max_slippage)` rounded up to a tick. Its size is the
   fewest lots whose proceeds on the visible bids, net of the maximum
   taker fee (ECON 10.4), reach
   `max(mm - collateral, -cash_usdc)`, or the whole holding in whole
   lots (amended by QA P72: at most what those bids show or one order's
   `max_qty`, whichever is more; see "The order size" below). The bids
   read are those at or above the limit, at most `liq.max_levels`, as for
   the plan. Unfilled XYZ stays held and is offered again at the next
   pass, like any unfilled plan order. The view is recomputed; `Healthy` ends
   the pass as `Recovered`.
3. **Plan.** The core calls the margin-rs plan function once. Inputs,
   all at this `seq` (N-MG1): the view of `L`; its positions in
   `Active` instruments only (instrument, kind, `Qc`, `M`, mark,
   `basis`, ECON 10.3): size in a halted or expiring instrument stays
   open; its reservations, empty after phase 1; the opposite-side book
   levels (price, contracts) of each such instrument, from the best,
   within the slippage cap, at most `liq.max_levels` **(new)**; the
   maximum taker fee per instrument (ECON 10.4); the rule of section
   6; the policy: target `liq.target`, default the `Default` exit
   condition `cash >= 0` and `collateral >= mm` (ECON 11.1;
   `CloseoutTarget::Maintenance`), the contract step `lot`, and the
   loss budget `B`, the `INSURANCE` balance at that moment **(new)**.
   The plan takes no level that would bring its projected equity below
   `-B`.

   *XM3-11a, with margin-rs 0.2.0 (amendment).* That release has no loss
   budget and one fee rate per plan: the core passes the largest taker
   rate of the instruments offered, so the simulated fees are never
   below the booked ones, and no `B`; a position in an instrument that
   is not `Active` is left out of the plan, its upnl counted in the
   plan's cash. The budget, the per-instrument fee and the option plan
   come with the release of N-MG2 (XM3-11b).

   *XM3-11b, with margin-rs 0.3.1 (amendment).* The plan covers every
   futures, perp and option position in an `Active` instrument; a short
   option's value (a long one counts zero, ECON 11.1) moves into the
   plan's cash like the upnl of a left-out future. The rule is the
   core's own M2 rule, passed to margin-rs as an `AccountMargin` with id
   `xynthex-m2/1`: each position's `(im, mm)` is the ledger's
   (`Ledger::position_margin`), so the plan's target is exactly the 2.8
   view's (margin-rs `short-option-im/1` uses a different `mm`). Futures
   and perps keep the exact tiered search; options are declared
   monotone and their levels are bisected, so a large option position
   plans within margin-rs's search budget. Each instrument's maximum
   taker rate is its fee rate, and `B` is the free fund. A plan that
   still exceeds the search budget ends the pass `PlanUnavailable`
   (nothing sent, no draw, still in liquidation), never `Fatal`; that is
   now the only meaning of `PlanUnavailable`. ADL (section 5) closes
   options like futures, at the same shifted cash, paid in full as a
   premium (ECON 10.3), and the residual counts an option's value in `e`: `e` is the equity of ECON 10.3, where a long option counts its full value, not the collateral of ECON 11.1 the plan measures, where it counts zero.

   *Note (XM3-12, n8).* A position left out of the plan also leaves the
   plan's target: margin-rs measures `collateral >= mm` without its
   requirement, so a plan can stop as met while the core's view, which
   still counts that position, is not `Healthy`. The pass then ends
   `Open` and the account is due again at the next view; nothing is
   lost, the halted size waits for its instrument. Output: reduce-only orders (instrument, side, contracts, limit
   price) in execution order (`CloseoutIntent::Reduce`), with the
   projected account.
4. **Execute.** The core checks each order (an instrument it offered,
   side opposite to `Q`, size at most `|Q|`, a whole number of lots,
   limit on the tick grid and within the cap) and sends it as an IOC
   limit. A failed check or a margin-rs error is a `Fatal` output
   **(new)** (CORE 2.3). Unfilled size stays open.
5. **Residual (new).** With the ledger after step 4 and the marks of
   `t`, the shortfall is `X = max(0, -e)`. `e` is the equity of ECON
   10.3 with XYZ at its liquidation value: `I_t * (1 - liq.max_slippage)`
   per unit, the worst price the spot sale accepts, and 0 when the
   balance is below one spot lot, which cannot be sold. The XYZ term is
   rounded half to even to quanta, so `X`, and `Y` below, are integers.
   `L` is **bankrupt** when `X > 0`. XYZ is **sellable** when `L` holds
   at least one spot lot. The spot book still sells it (O1); the value
   above only decides the shortfall while it is unsold. In order:
   - the view is `Healthy`: `Recovered`;
   - `L` has positions and `X > INSURANCE`: the fund is exhausted. Go
     to section 5 with `Y = X - INSURANCE`, whether or not `L` holds
     XYZ: a spot book that cannot absorb the XYZ never blocks ADL;
   - `L` has no futures, perp or option position and `X > 0`: if it
     holds sellable XYZ, `Open` with no draw: the fund is drawn only
     once the sellable XYZ is gone. Otherwise draw
     `d = min(X, INSURANCE)`; `ClosedCovered` when `d == X`, else
     `Uncovered`;
   - otherwise `Open`. This covers `L` with positions and
     `X <= INSURANCE`: nothing is drawn and nobody is deleveraged; the
     plan keeps working the position at later views, with the fund as
     its budget, and the draw comes once `L` is flat (D5: ADL only when
     the fund is exhausted).

Determinism (CORE 2.4): margin-rs code uses checked `rust_decimal`
arithmetic and `BTreeMap` only. The adapter turns integers into
`Decimal` exactly and writes ids as fixed-width decimal strings
**(new)**, so the string order margin-rs uses for ties equals the
numeric order. Taped, in order: the phase 1 cancels; then per account
`LiquidationStarted` with the view, the spot order outputs,
`LiquidationPlan` (rule id, orders, projection), the order outputs of
CORE 8.3, the postings and `LiquidationEnded` with the outcome
**(new)**.

**Insurance fund.** `INSURANCE` is the account reserved by ECON 10.1.
The manifest declares `insurance.endowment_usdc >= 0`, posted at `t_0`
as an `Endowment` entry from `EXTERNAL` (ECON 10.5) **(new)**. v1 has no
other inflow. A draw is one entry with cause `InsuranceDraw` **(new)**:
debit `INSURANCE`, credit `L`, refs the account. The balance never goes
negative, because every draw is a `min`. Draw amounts are differences of
ledger integers and need no rounding. An `Uncovered` remainder stays in
`debt` and in the CCP shortfall, as in ECON 11.2.

**Earmark (new).** When ADL runs for an `L` that holds sellable XYZ, its
postponed draw `X - Y` is earmarked: a reserved part of the balance,
kept as core state per account, with no journal entry. In sections 4
and 5, `INSURANCE` means the free balance, the ledger balance less the
earmarks, so no other draw or loss budget can use it. The draw of `L`
takes its earmark first. The earmark is released when that draw is made
or when `L` is `Recovered`; any part the draw does not need returns to
the free balance. Taped: `InsuranceEarmark` (account, amount, set or
released).

**The order size (QA P72, P73).** The orders of a pass are bound by the
instrument's `max_qty`, as any other order, and until 1.2.121 a pass
ignored it. When the visible bids did not reach the need, the spot sale
asked for the whole holding: with more than `max_qty` lots of XYZ (1,000
XYZ in the live market) the order was refused at every pass, no XYZ was
ever sold, and the plan closed the account's positions in its place. A plan
order of more than `max_qty` lots, which needs that much visible within the
cap, was refused in the same way: a second account with one large order near
the mark kept the first from being closed. Since then:

- a spot sale or a plan order over `max_qty` goes in several IOC orders, one
  after the other in the same pass, so the residual of the pass sees what the
  book could take, and a position is not deleveraged for a refused order. A
  pass sends at most ten for each position and ten for the XYZ, so its work
  is bounded; the next pass goes on with the rest. The plan record keeps the
  size planned;
- a spot sale whose bids do not reach the need asks for the holding, but no
  more than those bids show or than `max_qty`, whichever is more. It is not
  held to what the bids show: an iceberg hides a part, and levels past
  `liq.max_levels` are not read. A holding of at most `max_qty` lots is
  offered whole, as before, so a run with none larger keeps its outputs.

Auto-deleveraging, the insurance draw and the settlement of an expiry move
the ledger and send no order, so `max_qty` does not bind them. A run
recorded before with a refused order of this kind replays differently, as
with any change of the core (ADR 0027, point 5); no field is recorded for it.

### 4.1 The ordering policy of the plan (XM6-06, D12, xynthex#2)

**Today.** margin-rs 0.3.1 (the version `xynthex-core` resolves) orders
the plan's positions by maintenance requirement, largest first, ties by
instrument id (`src/liquidation.rs:1522`, "Largest maintenance first,
ties by instrument id"). The core passes no order of its own, so this is
the Xynthex order today. xynthex#2 (REVIEWER on margin-rs#22, n3)
asks Xynthex to declare it.

**Decision.** `liq.order` is declared per run, with two values:

| Value | Order of the plan's positions | Ties |
|---|---|---|
| `largest-mm` (default) | maintenance requirement (`Ledger::position_margin`, the `mm` of the 2.8 view), largest first | instrument id ascending (margin-rs today) |
| `cash-first` | the cash closing the position at its mark brings to `cash_usdc`, largest first: a future or perp its upnl at the mark (ECON 10.3), a long option its value, a short option minus its value | `mm` descending, then instrument id ascending |

The spot sale of step 2 stays first under both values (O1): it is not
part of the plan. Everything else in steps 3 to 5 is unchanged: the
target, the loss budget, the slippage cap and the levels.

**Why a second policy.** The `Default` exit needs `cash_usdc >= 0` and
`collateral >= mm` (ECON 11.1). Closing a position at its mark leaves
collateral unchanged but moves its upnl into cash, so the largest `mm`
first can realise a loss before a gain. The example of xynthex#2: an
account in `Default` with cash -5 USDC, position A losing (upnl -50,
`mm` 50) and position B winning (upnl +u, `mm` 25, u > 5).
`largest-mm` closes A in full first, which takes cash to -55, and only
then B. `cash-first` closes B first, which takes cash to u - 5 >= 0
before A is touched. XM6-19 carries this example as a test of each
value, with exact figures.

**Manifest and hashes.** `liq.order` is recorded in config schema
version 11 of the run files (`crates/xynthex-scenarios/src/run_files.rs`,
whose versions are documented above `CONFIG_SCHEMA`), written only for
a run that declares `cash-first`. Version 11 is version 7's blocks with
`liq.order` appended to the `liq.*` record. Like versions 8, 9 and 10,
which are each written only for the run that declares their feature and
exclude one another (`run_files.rs:1310` to `1312`), version 11 excludes
them: a run that declares `cash-first` together with external feeds or a
lockstep group is refused at validation until a later version combines
them. A manifest of versions 2 to 10 reads as `largest-mm`. A
`largest-mm` run keeps writing exactly the version it writes today, so
no input, scenario or output hash moves; a `cash-first` run has its own
scenario hash. CORE 10.2 (`core-sequencer.md`, "Manifest") is amended by
XM6-19 to name the field. XM6-19 itself writes no version 11: it
refuses `cash-first` at validation, and version 11, with margin-rs taken
from the release that offers the ordering, comes with the follow up.

**Where the order is applied (coordinator decision (a)).** margin-rs
0.3.1 sorts the plan by maintenance itself
(`src/liquidation.rs:1522`) and has no ordering option, so Xynthex
cannot order the plan it passes. There is no fallback: a manifest that
declares `cash-first` is refused at validation until a margin-rs
release supports the ordering; the follow up of XM6-19, not XM6-19,
takes margin-rs from that release (X-M6 plan section 4, "margin-rs ordering option").
`largest-mm` needs nothing new.

### 4.2 The live market (feat/liquidation-impact)

Until 1.2.23 the `serve` presets ran with `liq.*` and the fund unset:
`xynthex-m2/3` cancelled the risk increasing orders of an account that
is not `Healthy`, but nothing closed a position, however far under
water. The presets `seconds`, `short` and `continuous` now declare
(`RFullConfig::with_live_liquidation`):

| Parameter | Live value | Why |
|---|---|---|
| `liq.max_slippage` | 0.01 (since QA P70; 0.05, the default of section 3, until 1.2.119) | what a user can win by pushing a book into the liquidations of others; see "The slippage cap" |
| `liq.option_max_slippage` | 0.05 (since QA P70; unset before, so `liq.max_slippage`) | after a fall the offers of an option rest further than 1 % from its mark; see "The slippage cap" |
| `liq.max_levels` | 10 | the levels the layered base maker rests a side |
| `liq.target` | `MaintenanceBuffer` (since 1.2.26; `Maintenance` in 1.2.25) | a pass closes what brings `collateral` to `mm` plus 10 % of it, not the whole book of a trader who is merely short of margin |
| `liq.order` | `largest-mm` | the default; `cash-first` stays refused until the margin-rs release (XM6-19) |
| `liq.bankrupt_wait` | 30 s (since QA P71; unset before) | the longest an account with positions stays with a shortfall; see section 5.1 |
| `insurance.endowment_usdc` | 1,000,000 | a tenth of one agent's 10,000,000 USDC (`AGENT_CASH`), R-M3's covered variant's |
| `adl.max_shift` | 0.10 | the default (O2) |

**The slippage cap (QA P70).** Until 1.2.119 the live value was the default
of 5 %. The pass of an account trades without latency with whatever rests
within the cap, so a user with two accounts could rest a bid 4.6 % below a
future, sell every other bid away with the second account, let the impact
of that flow (ADR 0017) take the accounts near maintenance below it, and
buy their positions at the far bid seconds before the index came back. The
live preset was run with the market makers of the live roster and eight
accounts long a dated future, 5 % above their maintenance margin; "others"
is their notional together, and each figure is what the two accounts win.
These runs are older than the impact and the market makers of 1.2.126 and
1.2.127; "The known limit" below has the figures since:

| Attack | Others | 5 % | 1 % |
|---|---|---|---|
| far bid, 10 s, three seeds | 8.1 M | 174,000 to 181,000 | -47,000 to -56,000 |
| far bid, 10 s (60 s at 1 %) | 24.2 M | 724,000 | -74,000 |
| bid just inside the 1 % cap, moved with the mark, 30 s, three seeds | 8.1 M | | -30,000 to -33,000 |
| the same | 12.1 M | | 7,000 |
| the same | 16.1 M | | 35,000 |
| the same, two seeds | 24.2 M | | 62,000 to 80,000 |

At 5 % the attack paid from about 3 M USDC of others' positions. At 1 % the
cost of the push is above what the cap leaves to win. A cap of 2 % was not
enough (the bid just inside it won 8,000 at 8.1 M), and one of 0.5 % closes
less in a fall.

*What makes the attack dear* is the inventory limit of the future's market
makers, and not the size they show: to keep the book pushed the attacker
has to fill them up to their limit. With 8.1 M of others' positions, the 1 %
cap and the attack just inside it, one seed each, the limit of the far maker
decides what the two accounts win:

| Limit of the far maker, lots | The two accounts win |
|---|---|
| 500,000 | -30,974 |
| 250,000 | -9,107 |
| 125,000 | -3,096 |
| 50,000 | 2,324 |

So a roster with little inventory in a future undoes part of what the cap
gives. The admin panel warns below 250,000 lots for a future.

*The known limit.* The cap bounds the prize of each lot, not the number of
lots, so with enough of others' positions at the edge of their margin at the
same time the attack still pays. Measured on 1.2.127 with its own roster and
the bid 0.95 % below the mark, two seeds. What changes what it wins is how far
down the second account sells the other bids away: to 0.4 % below the mark it
spends less than to 0.7 %, the distance tried before.

| Others | Best attack found at 1 % | The two accounts win |
|---|---|---|
| 8 M | down to 0.4 %, 30 s | -8,600 to -8,500 |
| 16 M | down to 0.4 %, 30 s | 0 to 700 |
| 24 M | down to 0.4 %, 30 and 60 s | 5,000 to 9,200 |
| 48 M | down to 0.4 %, 60 s | 44,300 to 48,600 |

**This corrects the earlier figures for 24 M.** They had the attack losing
3,000 to 41,000 USDC there, and came from selling down to 0.7 %: the attack
was badly fitted, and 24 M was not closed. With 48 M the other accounts lose
280,000 to 550,000 USDC in 60 s with a cap of 1 %, 0.75 % or 0.5 %: a lower cap
takes from what the attacker wins, not from that damage.

The cap stays at 1 %, for what a lower one does in a fall and because none
of those tried closes 24 M: fitted to each cap, the attack wins up to 9,400
there at 0.75 % and up to 9,700 at 0.5 %, and at 0.5 % it also begins to pay
with 8 M (1,200 to 1,400) and 16 M (4,500 to 5,500).

*A lower cap in a fall.* The index falls with nobody attacking, and eight
accounts are long one dated future, 5 % above their maintenance margin. Each
cell is the median of three seeds, 10 minutes after the end of the fall: what
the fund pays in thousands of USDC, the share of the lots closed by ADL, and
how many of the eight accounts were below zero at some point.

| Others | Fall | 1 % | 0.75 % | 0.5 % |
|---|---|---|---|---|
| 8 M | 5 % in 30 s | 0, 0 %, 0 | 5, 0 %, 1 | 19, 5 %, 3 |
| 8 M | 10 % in 30 s | 0, 0 %, 0 | 14, 0 %, 1 | 197, 27 %, 5 |
| 8 M | 20 % in 30 s | 116, 0 %, 3 | 116, 0 %, 3 | 131, 0 %, 3 |
| 24 M | 5 % in 30 s | 59, 42 %, 4 | 112, 50 %, 6 | 73, 62 %, 6 |
| 24 M | 10 % in 30 s | 708, 51 %, 5 | 884, 54 %, 6 | 1,000, 80 %, 8 |
| 24 M | 20 % in 5 min | 273, 55 %, 8 | 272, 55 %, 8 | 348, 54 %, 8 |
| 48 M | 5 % in 30 s | 184, 71 %, 6 | 249, 76 %, 7 | 165, 78 %, 7 |
| 48 M | 10 % in 30 s | 1,000, 77 %, 7 | 1,000, 84 %, 8 | 1,000, 93 %, 8 |
| 48 M | 20 % in 5 min | 777, 78 %, 8 | 769, 77 %, 8 | 911, 77 %, 8 |

1,000 is the whole fund. In a fast fall a lower cap closes later, and more
accounts go below zero first. In the falls over 5 minutes not in the table
(all but 20 % with 24 M and 48 M) the three caps end close to each other; the
widest gap is 5 % with 48 M, where the fund pays 18,000, 28,000 and 34,000. No
account of the table was below zero at the end. The accounts had
counterparties with ample cash, so that ADL always had somebody to close
against.

*Caps that vary, tried and left out.*

- By the size in liquidation: 1 % times a threshold over the notional in
  liquidation in the instrument, between 0.25 % and 1 %. With a threshold of
  24 M nothing changes up to 24 M, and at 48 M the attack ends between -1,600
  and 6,200; but at 36 M it still wins 16,000 to 18,900, and in a fall with
  48 M it does what 0.5 % does. With 16 M it ends between -10,100 and -5,800 at
  48 M held for 60 s, but wins up to 10,500 held for 180 s, and in the fall of
  10 % in 30 s with 24 M the fund pays 958,000 in place of 708,000.
- By the distance between the book and the mark: 1 % only while the book
  shows enough within 0.3 % of the mark, 0.3 % otherwise. The attack fitted to
  1 % loses 54,000 to 71,000; one fitted to the rule was not run. In the fall
  of 10 % in 30 s with 8 M the fund pays about 280,000 in place of nothing, and
  seven or eight accounts go below zero.
- By time: 0.3 %, and 1 % once the near book has been empty for 90 s. The
  attacker waits: held for 120 s with 48 M it wins 70,000 to 92,000.

*Not measured.* A margin that grows with the size of a position, or a limit
on how much of a future can be held near its margin, would act on the number
of lots, which no cap does. It is an idea and nothing here supports it yet.

*What 1 % costs in a real fall, against 5 %.* Measured when the cap changed.
The index fell 8 % in 20 s and stayed
there, three seeds, each followed for up to 25 minutes. Four of the eight
accounts end below zero with either value, and by about as much. The
fund pays 37,800 to 41,900 USDC at 1 % and 37,900 to 38,500 at 5 %, where
two of the three runs ended with the fourth account still open and a
further 1,500 to 2,500 below zero. They close sooner at 1 %: all four within
66 to 184 s, where at 5 % the last took 390 s in one run and more than 1,400
s in the others. With both values about a fifth of the lots are
still open at the end, of accounts above zero: no bid is left in that
future, and the cap does not change it.

*Options keep 5 %.* `liq.option_max_slippage` is a cap of its own, a share of
the option's mark. After the same fall the offers of a put rest 1.5 % to
2.5 % above its mark, so a cap of 1 % (with the floor of 0.1 % of `I_t`,
about 1.15 %) does not reach them: after 340 s it had closed 0.7 % of 80,000
lots sold and 7 % of 8,000, where 5 % closed 2.1 % and 17 %. With 5 % on
options and 1 % on the rest they close as with 5 % on all. The far bid or
offer did not pay on options with either value. An option keeps the floors
of section 3.

*What each product is valued at.* The caps decide the orders. In the
shortfall `X`, and so in the insurance draw and in ADL, futures, the
perpetual and options are valued at their marks, with no cap, so the
options' cap is not in them. Only XYZ is valued at its liquidation price
there, and it keeps the common `liq.max_slippage`, the worst price its own
sale accepts: two values for the same XYZ would draw on the fund for a loss
the sale cannot make. At 1 % an account's XYZ is sold at no less than
`0.99 * I_t` and counts as that, in place of `0.95 * I_t`: a smaller
shortfall while it is unsold, never a larger one. A spot book with no bid
within 1 % of the index leaves the XYZ unsold until the next view, as one
with none within 5 % did. In the fall above, two seeds, eight accounts with
50 XYZ each sold all of it for the same USDC with either value.

*Record.* `liq.max_slippage` is in the risk record, so a run recorded before
replays with its 5 %. The options' cap is not a field of that record, which
has no version of its own: it goes around the fundamental block, at version
24, only in a run that declares it, and a reader that does not know it
refuses the run. Unset, an option takes `liq.max_slippage`, so a run recorded
before means what it did.

**The cushion (QA N34).** A pass under `Maintenance` closes the fewest
lots that make the account `Healthy` at the marks of `t`, so it ends with
`collateral` at `mm` and almost nothing to spare. That is what it was
asked for, not an error; but the next mark, one basis point lower or
moved by the closing orders themselves, puts the account under `mm`
again, and production showed three liquidations in four seconds, each
cancelling the account's orders. `MaintenanceBuffer` asks for
`mm * 1.1` (`MAINTENANCE_BUFFER`) in the reassessment, the spot sale and
the plan. A linear position at `mm` closes about a tenth and then has
room for a move of about 0.5 %. `Initial` was the other choice: `im` is
twice `mm`, so it would close about half. An account is still due only
below `mm`. The target needs an M2 rule (`liq.target` otherwise).

**Who it applies to.** Every account the core margins: external accounts
(guests, Google users, accounts carried across runs, ADR 0026) and the
agents. The agents do not reach it in practice: every agent is endowed
with 10,000,000 USDC (`AGENT_CASH`) and each maker also with the whole
notional of its inventory limit (`maker_endowment`); in the measured
runs of the preset (section 2.1 of ADR 0017, ten minutes each, and the
hour of the release gate) no agent is due. A pass
cancels the account's resting orders, closes its positions with
privileged IOC orders (session 0 in the account's reports), draws on the
fund for a shortfall once flat, and ends with an outcome; the web app
shows the status, the outcome and the closing fills (Margin and risk,
Account events, and a notice above the positions).

**Across runs.** The fund is a run's: each run posts its endowment at
`t_0` from `EXTERNAL`, like every agent's, and a draw lasts the run.
Accounts carry their balances and positions (ADR 0026) and are margined
afresh at the new marks, so an account carried short of margin is due at
the first view of the next run. Liquidation, the fund and their
parameters are not part of the soft continuity identity
(`scenario_identity`): they change no calendar, price or listing, so the
first run after the upgrade continues `carry.json` and
`account_carry.json`.

**Record.** `liq.*` and the fund are the risk record of the R-FULL
initial config block, which every version from 2 carries (R-M3's
liquidation variants write it), so the change needs no new version: a
run recorded before has no `liq` and no fund in it and replays and
re-simulates as it ran. `MaintenanceBuffer` is a new tag (3) of the
record's target, so a 1.2.25 run reads back as `Maintenance` and keeps
its rule. The option allowance, the orders a futile pass keeps and the
taped `Recovered` of a view are not in the record: a run recorded by
1.2.25 or before in which one of them occurs replays differently, as any
core change does (ADR 0027 point 5, `verify --allow-core-drift`). `liq.order` is not in the record, as before:
`largest-mm` is the only order a run can declare. The options' slippage cap
is the exception to "no new version": version 24, above.

**What the fund may be made to pay (QA N32).** A live fund is worth
draining: a user with two accounts sells to one from the other at a price
the first cannot pay. Until `xynthex-m2/4` a risk-reducing order was
exempt from every collateral test, so an account could buy back a
worthless short option at 7,825.73 from the user's other account, or close
a leveraged perpetual position at the edge of the price band, and end
below zero; the pass then closed it as `ClosedCovered` and the fund paid.
`xynthex-m2/4` (ECON 11.2) admits a risk-reducing order only at a loss the
account can pay, cancels at each view the resting orders whose loss no
longer fits, and options have a price band (ADR 0027). The liquidation
orders themselves are untouched. What still reaches the fund is market
risk: a move past the maintenance margin before the view that closes the
account, and the slippage of the pass, at most `liq.max_slippage` (on an
option, the allowance of section 3).

### 5. Auto-deleveraging

Every row is **(new)**, except the cap default (O2). `L` is the
bankrupt account and `Y > 0` the integer part of its shortfall the whole
fund cannot cover (section 4 step 5). It runs whether or not `L` holds
XYZ. With `Y = 0` this section does not run.

| Item | Rule |
|---|---|
| Trigger | `Y > 0`. All futures, perp and option positions of `L` are closed in the same input, by `InstrumentId`. Spot has no position and is never deleveraged; XYZ is sold only by section 4 step 2. The fund is drawn after the closes, and only if `N_all > 0` and `L` holds no sellable XYZ: one `InsuranceDraw` of the whole balance, `X - Y`. Otherwise nothing is drawn here: while sellable XYZ remains, the amount `X - Y` stays in `debt` and is drawn at the pass where the XYZ is gone (section 4 step 5) |
| Ranking | counterparties of `i` are the participant accounts with a position of the opposite sign. Accounts with `in_liquidation` set are last-resort counterparties: they rank after every other account, by the same key and tie-break among themselves, so two liquidating accounts on opposite sides with no other holder close against each other. Per counterparty `c`, in quanta, from the ledger when the step starts: `u = upnl(c, i)` (ECON 10.3), `b = max(abs(basis(c, i)), 1)`, `n = max(notional at mark, 1)`, `k = max(collateral(c), 1)` (ECON 11.1). Profit ratio `u / b`, leverage `n / k`. Order within each group: accounts with `u > 0` first; then the score, descending, `(u * n) / (b * k)` when `u > 0` and `(u * k) / (b * n)` otherwise; then ascending `AccountId`. Scores are compared by cross multiplication with no division: each of `u`, `n`, `b`, `k` must fit a signed 64-bit integer (a larger value halts the run, ECON 2.2 rule 5), and each product of four is formed in a signed 256-bit integer, which cannot overflow |
| Allocation | walking the ranking, each counterparty closes `min(remaining, abs(Q_c))` lots, so the last one may be closed in part (partial ADL). Its resting orders on `i` are cancelled first, with reason `AutoDeleverage`, to keep the reservation rule of ECON 11.2. Positions sum to zero per instrument, so the opposite side always covers `L` and every position of `L` is closed |
| Price | a counterparty is **bankrupt** when its own `X > 0` (section 4 step 5) as the step starts; only an account in liquidation can be. Lots closed against a bankrupt counterparty close at the mark `m_i`, with no shift, so debt never moves between two bankrupt accounts. `N_all` is the sum, over all lots closed, of `abs(Qc_i) * M_i * m_i` at the marks of `t`, each position and counterparty rounded half to even to quanta; `N` is the same sum over the lots closed against counterparties that are not bankrupt. Both are integers, and so is `Y` (section 4). The shifted lots carry their share: `Y_s = floor(Y * N / N_all)`, formed in 256 bits, and `Y' = min(Y_s, floor(adl.max_shift * N))`, with `adl.max_shift` declared in `[0, 1)`, default 0.10 (O2). On the shifted lots the bankruptcy price is `p_i = m_i * (N + s_i * Y') / N`, with `s_i = +1` when `L` is long and `-1` when short. No `lambda` or price is stored or rounded: only the integers `Y`, `Y'`, `N` and `N_all` are. If `N = 0`, `Y' = 0` |
| Journal | a close is not a book trade. Each side settles against the CCP, cause `Adl`. With `A / D` the exact value of the closed `abs(Qc) * M * m_i` in quanta (`D` a power of ten), the gross cash of one account on one instrument and one counterparty is one checked division of signed 256-bit integers: `A * (N + s_i * Y') / (D * N)` on shifted lots and `A / D` on lots closed at the mark. The flow of `L` is rounded in its favour (up when it receives, down when it pays); a counterparty's is rounded half to even; the CCP absorbs the residual. Futures and perps pay that cash less the released basis, options pay it in full (ECON 10.3). This extends ECON 2.2 rule 4. `L` gains `Y'` in all, up to rounding. The ledger sums to zero after the input (ECON 10.1) |
| Fully allocated | `Y' = Y`, which needs `N = N_all` and no cap: the equity `e` of `L` then equals minus the amount not yet drawn, up to rounding. If it is lower, by at most one quantum per position closed, one `Adl` entry from the CCP makes up the difference. Outcome `ClosedByAdl`, or `Open` while `L` holds sellable XYZ |
| Not fully allocated | `Y' < Y`, by the cap or by lots closed at the mark: no top-up. The part `Y - Y'`, that is the cap excess and the share `Y - Y_s` those lots would have carried, stays in `debt` and in the CCP shortfall (ECON 11.2; O2). Outcome `Uncovered`, or `Open` while `L` holds sellable XYZ |
| No counterparty | cannot happen for an open position, since accounts in liquidation are counterparties of last resort. `N_all = 0` only when every mark of `L` is zero: the closes are then at the mark, nothing is drawn and the shortfall stays in `debt`, outcome `Uncovered`. A flat account whose debt exceeds the fund has nothing to deleverage: `Uncovered` (section 4) |
| Output | `AdlClose` per instrument: the integers `Y`, `Y'`, `N`, `N_all`, and per counterparty its rank, lots, whether it closed at the mark, and an `ExecId` on each side |

### 5.1 The bound on a shortfall (QA P71)

**The problem.** An account with positions and `0 < X <= INSURANCE` was
`Open` for as long as no book closed it (section 4 step 5). After a fall
of 22 % eight accounts short 1,000 puts each, in a book that offers about
35, stayed below zero for more than five minutes, with nothing drawn and
nobody deleveraged. Each account was also held against the whole fund by
itself: eight that owed 1.4 M USDC together, each less than the fund of
1 M, stayed open too, and when one alone owed more than the fund, the first
in account order took all of it and the other seven ended `Uncovered`.

**The rule.** With `liq.bankrupt_wait` declared, sub-step 2.9 has two
phases. In the first, each due account has its cancels, spot sale and plan,
in account order. Then the fund is shared on one picture of the ledger, and
in the second each account has its residual, in the same order.

| Item | Rule |
|---|---|
| Clock | kept for each account with a futures, perp or option position and read at every 2.8, on simulated time. It counts the time with `X > 0`. A time with `X = 0` stops it and does not erase it: what it had counted is forgotten only after a whole `liq.bankrupt_wait` with `X = 0` without a break, or once the account is flat. A shortfall that only falls does not stop it |
| Picture | taken once in the step, after the plan of the last due account and before the first residual. It has every account in liquidation with `X > 0`, and the free balance of the fund |
| Enough | when the free balance covers the needs together, each need being `X` less the account's own earmark, an account whose clock reached `liq.bankrupt_wait` is closed by section 5 with `Y = 0`: every position at the mark, the fund paying the whole `X`. Any other account with positions is `Open` |
| Not enough | every account with `X > 0` is settled in this step, with no wait: its share of the free balance is `floor(free * need / sum of needs)`, and the quanta the floors leave go one each to the accounts in `AccountId` order. Section 5 runs with `Y = X` less the share, and a flat account draws its share |
| Limits | nobody gets more than its `X` as its turn comes, nor more than the free balance then, so the sum never exceeds the fund. A close of an earlier turn can change the `X` of a later one: the later takes the lesser of the two |
| Kept orders | an account that kept its risk reducing orders (section 4) is not closed in that step. One about to be closed does not keep them, so this is an account that crossed only within the step: it is in the picture and is closed in the next |

All of it is integer arithmetic on the state of the core, so a replay gives
the same closes. The clock is in the checkpoint (schema 4); one without it is
read as no time below zero. It starts again with each run of the live market.

**Why 30 s, at the mark, and the whole position.** Measured on the fall
above. Closing at 30 s costs the counterparty 425 to 4,479 USDC of a gain of
about 149,000 against waiting. At 60 s it gains 764 to 1,112 more and the
fund pays 11,691 USDC in place of 6,100. Futures mostly close by themselves
in 10 to 32 s. A close of part of the position would leave the rest to fall
further below zero at the fund's expense.

Measured with the rule, the same fall and eight accounts short of the same
put, 150 s, one run each:

| Puts short | Without the bound | With it |
|---|---|---|
| 8,000 | seven accounts open at the end, 50,209 USDC below zero together | all closed at the mark after 30 s, nothing below zero |
| 240,000 | eight open, 1.71 M below zero | all closed at once with a share of the fund each, nothing below zero |
| 1,600,000 | all closed at once, one with the whole fund and seven `Uncovered`, 6.38 M below zero | all closed at once, none `Uncovered`, nothing below zero |

**What a user can take with it (the rules of N32).** A pair of accounts,
one short and one long, can hold the mark away from the index for the whole
wait: the fund then pays the shortfall of one and the other is closed at
that mark. The mark of an option is from a model, not from its own book, so
what can be moved is the index, by at most 3 % with the impact of orders, and
the basis of a future, clamped to 5 %, or of the perpetual, to 3 %. Together
they are less than the 10 % of initial margin, so an account at its initial
margin is not taken below zero by a push alone. An account that a real move
left without margin can be, and then the fund pays. That was so before: the
partner could offer in the book within the slippage cap of the same mark, and
the liquidation bought it there, above the mark. In the test
`a_held_mark_pays_a_pair_no_more_than_the_book_did` the fund pays 18.03 USDC
by the new close and 29.97 by the book at the same second, on a notional of
1,110. The bound makes that gain no larger and does not remove it.

**Known limit: two accounts of one user can be paid by the fund.** One
sells and the other buys the same, far more than the makers absorb. After a
move larger than the margin the seller loses its margin and no more, the
buyer is paid at the mark, and the fund pays the difference. The fund is
endowed again at each run, so it can be repeated. The book already allowed it,
by an offer of the buyer next to the mark, and pays the pair slightly more
than the new close does. It is accepted: the money is simulated and a user
deposits without cost, so an emptied fund gives nothing that a deposit does
not. What it costs is the fund of the others for the rest of that run.

**Rejected: the close at the bankruptcy price, before the fund.** The mark
moves by what the account is missing, up to a maximum shift, and the fund pays
only past it. What the pair makes, in USDC, in a test of the core with 1,000
lots, a fund of 5,000 and a seller at its initial margin:

| Case | At the mark (chosen) | Bankruptcy price, shift up to 10 % | Shift up to 99 %, and no fund spent in the book |
|---|---|---|---|
| Future, index up 15 %, no offer | 48 | 0 | 0 |
| The same, the buyer offers next to the mark | 54 | 54 | 0 |
| Future, index up 30 %, no offer | 198 | 68 | 0 |
| The same, with the offer | 205 | 205 | 0 |
| Put, index down 30 %, no offer | 1,295 | 995 | 0 |
| The same, with the offer | 1,308 | 1,308 | 0 |
| Put, no offer, and an honest holder with more leverage | 1,295 | 1,295, of which 300 from the honest holder | 1,295, all from the honest holder |

With the shift of 10 % (O2) it does not stop the pair: the book goes round it,
and 10 % of an option's premium is little against the loss of its seller. With
the wider one it takes from honest holders what the fund would pay, since
auto-deleveraging reaches first those with more profit and leverage. In the
live market, after the fall of 22 % above, one honest holder of the 8,000 puts
made 149,960 USDC by the close at the mark, 134,016 with the shift of 10 % and
96,529 with the wider one; with 240,000 puts 3.84 M, 3.52 M and 2.84 M. It
also reverses D5, under which the fund pays first, and the wider shift changes
O2.

**What the counterparty is told.** The close is an ordinary ADL close: an
`AdlClose` report on each side (WebSocket `adlClose`, FIX execution report
with `Text` `AutoDeleverage`, SBE `AdlClose`). A counterparty that held the
position as a hedge keeps the other leg, so its exposure can change sign.

**Recording.** The bound goes around the fundamental block, at version 26
(`RFULL_CONFIG_SCHEMA_BANKRUPT_WAIT`), outside version 24 and inside version
23. A run without it keeps its bytes and its outputs.

### 6. The portfolio margin rule

The rule is a scenario rule; every row is **(new)**. Its proposed id is
`xynthex-scenario-pm`, version 1, to be fixed by the margin-rs release.

| Item | Rule |
|---|---|
| Split | the core computes scenario marks, because option repricing needs the `libm` kernel of ECON 6.8 and margin-rs denies binary floats (`Cargo.toml` lints). margin-rs receives values only and does the netting, the maximum, the floor and the rounding. Amended by XM4-00: the core's admission and collateral views compute the same exact figures in fixed-point integers (`scenario_exact`) inside a domain where margin-rs cannot fail and its results are exact: the rule margin-rs would build is one it accepts (the cash scale at most 18, the four floor rates in [0, 1], both price grids and the volatility moves non-empty), every margin-rs validation of the legs and orders passes (positive multipliers, linear marks and limits positive, option marks and limits and every scenario value of both grids at least zero, every scenario value present, positive underlying prices), the scale `K` of the largest product margin-rs forms is at most 28, a bound on every sum it forms over both sets is below `2^96` units of `10^-K`, and the gate's dense table was built for the rule's grids; outside it they ask margin-rs, with its result or its error; margin-rs stays the definition, the property test of XM4-00 a debug-build comparison of every fast figure and `make gate-slow` (the host option that turns the fast path off) hold the two equal, and the liquidation plan still runs in margin-rs |
| Scenarios | the manifest declares three vectors of exact decimals. Defaults: `im` price moves `[-0.10, -0.05, 0, 0.05, 0.10]`; `mm` price moves `[-0.05, -0.025, 0, 0.025, 0.05]`; volatility moves `[-0.25, 0, 0.25]`. A scenario `s` is a pair `(x, v)`, indexed by price ascending, then volatility: 15 for `im` and 15 for `mm`. Linear positions use no scenario mark: their loss is the exact product `-Qc * M * m * x`. An option is repriced by the ECON 6.8 kernel with its forward times `(1 + x)` and `sigma_mark` times `(1 + v)`, and only that value `m_s` is rounded, half to even to the mark decimals; it is never published and never replaces a mark |
| Requirement | for scenario `s`, exact: `R_s` is the sum of `-Qc * M * m * x` over futures and perps, plus the sum of `Qc * M * (m - m_s)` over short options, less the sum of `Qc * M * m_s` over long options. `im = round_up(max(0, max_s R_s) + F + G)` over the `im` scenarios with the `im` floors, and `mm` likewise over its own scenarios with the `mm` floors. A tie on the worst scenario takes the lowest index. Collateral stays the ECON 11.1 figure |
| Floors | each floor rate is declared separately for `im` and `mm`, the `mm` default at half the `im` one, as `mm / im` for linear positions. `F = rate * I_t * M * short contracts`, with `pm.short_option_floor_im` default 1 % and `pm.short_option_floor_mm` default 0.5 %. `G = rate * (gross - abs(net))`, with `pm.linear_spread_floor_im` default 1 % and `pm.linear_spread_floor_mm` default 0.5 %, and with `gross` the sum of `abs(Qc * M * m)` and `net` the sum of `Qc * M * m` over futures and perps. `G` exists because a uniform price move leaves a calendar or future against perp spread almost free of margin; it is zero for a single linear position |
| Rounding | ADR 0009 rounds per position; a portfolio figure has no per-position parts. The sum and the maximum are exact, and the account figure is rounded up once to `c_q`: new ECON 2.2 rule 7. The breakdown is the worst scenario index and each position's exact term in it |
| Resting orders | ECON 11.2 counts resting risk-increasing orders as filled. Under netting: an order `o` filled at its limit `p` loses `l_os = Qc * M * (p - m_s)` for a buy and the negative for a sell, with `m_s = m * (1 + x)` exact for a linear order. Admission requires `collateral - max_fee >= round_up(max(D_adm, max_s(R_s + sum_o max(0, l_os))) + F_adm + G_adm)`, over the new order and all resting ones (amended by XM3-13b; `D_adm` below). The scenario term is the exact worst case over every combination of fills. `F_adm` counts, per option, `max(0, -Qc + contracts of resting and new sells)`: short contracts plus the risk-increasing sells. `G_adm` values each linear order at the mark, `abs(Qc * M * m)`, as positions are: it uses `gross` plus that notional of every linear order, and `max(0, abs(net) - that notional of the orders against the sign of net)`. Both use the `im` rates. The two floors are upper bounds, so the figure never understates. The risk-reducing exception of ECON 11.2 stays, amended below |
| Collateral loss of a fill (XM3-13b) | `D_adm = sum_o max(0, d_o)`, with `d_o` the ECON 11.1 collateral the order loses when it fills at its limit `p`, `m` the mark: a linear buy `Qc * M * (p - m)`, a linear sell `Qc * M * (m - p)`; an option buy `Qc * M * p` on the part that opens or adds a long and `Qc * M * (p - m)` on the part that closes a short; an option sell `Qc * M * (m - p)` on the part that opens a short and nothing on the part that closes a long (its gain `p` is ignored). The part that closes is allocated from the position held, shared by the orders of one instrument and side in order id order, the new order last: an allocation per order against the whole position would count the same contracts as closed by each order and understate a subset that opens. Why: for each order `l_os` is exactly the change of `R_s` plus `d_o`, and after a subset `S` of fills collateral is at least `collateral - sum_S d_o`, so the amended bound gives `collateral' >= max(0, max_s R'_s) + F' + G'` for every subset. Without `D_adm` a very negative `R_s` (long options at full value) absorbs a fill's loss in the clamp at 0 and the fill takes the account below its requirement: an account with 1 USDC long 10 deep calls buying a perp at 200 against a mark of 100 was admitted and left at collateral -99 against `mm = 0`; an option buy at its mark into `ReduceOnly` likewise |
| Risk-reducing orders (XM3-13b) | under this rule an order `o` is risk-reducing when it passes the ECON 11.2 per-instrument test and, with the account's other resting orders `O` kept on both sides, filled at its limit it does not raise the admission requirement minus collateral: `d_o + B(P', O) <= B(P, O)`, exact before rounding, with `B = max(D_adm, max_s(R_s + sum_O max(0, l_os))) + F_adm + G_adm` the amended admission figure over `O`, `P` the positions held and `P'` those after `o`. With `O` empty, `B` is the `im` figure and, since `R_s + l_os = R'_s + d_o` for one order, the test is `max(d_o, max_s(R_s + l_os)) + F' + G' <= max(0, max_s R_s) + F + G` with the floors of the filled position; the admission bounds of `o` itself are not used, because `G_adm` counts its notional and would refuse a plain reduction. Judging `o` alone is not enough: a credit sale split into orders that are each exempt, or a reduction that removes the cover of a resting order, would pass. Otherwise the order takes the normal test. Consequences, accepted for v1: a `ReduceOnly` account with a hedged book cannot leg out of it one leg at a time when the first leg raises requirement minus collateral; a market order is judged at its collar limit |
| Loss of a risk-reducing order (QA N32) | the test above bounds the requirement minus collateral, not the collateral: an account at 40 with 20 perpetuals at 100 could sell 10 at 95 and end at -10. The order must also pass the loss test of `xynthex-m2/4` (ECON 11.2): its loss against the mark, its largest fee and the losses of the resting orders fit in collateral (equity for the sale of a long option), else `InsufficientCollateral`, or the clip of an immediate order. It applies to every run of this rule after 1.2.25; the cancel at the views is `xynthex-m2/4`'s alone, so here a resting order admitted earlier can still fill at a loss the account no longer covers. `serve` does not offer this rule |
| `mm` above `im` (XM3-13b) | the manifest is refused unless the `mm` price moves lie inside the `im` range and each `mm` floor rate is at most its `im` one. That does not exclude `mm > im`: the default `mm` points `+-0.025` are not `im` points, and a short butterfly centred on one can make it the worst scenario. Accepted for v1; the default grids are unchanged |
| Manifest | `margin.rule` (id and version), the grids and the floor, with the margin-rs version and checksum (ADR 0008; CORE 10.2) |

**margin-rs today** (local checkout, `342b2de`): version 0.1.0 with
`publish = false`, no tag and no changelog. It has `linear-im/1` only
(`src/rules/initial_linear.rs`; options are `UnsupportedInstrument`),
`maintenance::assess`, and `liquidation::plan_liquidation` for linear
positions under a rule with no netting (`PiecewiseLinearMargin`). It has
no portfolio rule, no option margin, no insurance fund and no ADL
(`docs/liquidation.md`, "Out of scope"). Required upstream:

- **N-MG1:** a view type with `im`, `mm`, `state`, `debt`, positions
  and reservations at one `seq` (its `CollateralView` has four fields).
- **N-MG2:** a plan over options and under the scenario rule, the loss
  budget, and a fee per instrument. The spot sale, the fund and ADL
  stay in the core (X2 a) **(new)**.
- **Rule:** the scenario rule above, with per-scenario values as input.

ADR 0013 rows each adopted function must meet:

| Function | Rows |
|---|---|
| Scenario requirement | Admission (ECON 11.2 as amended here; the core stays the admitter, ADR 0008); Marks (scenario marks are labelled and replace nothing); CORE 2.4; vision 4.8 |
| Liquidation plan | Same-instant order (CORE 2.2: every tie-break explicit); Ledger (it books nothing; its cash conventions equal ECON 10.3 and 10.4); Marks; CORE 2.4; vision 4.8 |

`maintenance::assess` is not adopted: the core computes the state.

### 7. Tests the implementation slices carry

| Slice | Tests |
|---|---|
| XM3-10 | the exported view equals the core's at the same `seq`; `linear-im/1` and the core agree per position at the default rates; id order equals string order |
| XM3-11 | no trigger at `collateral == mm`, trigger one quantum below; every cancel of phase 1 precedes every order; two due accounts on one instrument: neither fills against the other, and the second is reassessed and may end `Recovered`; the spot sale: sized to the need, unfilled XYZ offered again at the next view; a plan order is not rate limited or margin checked; no order beyond `liq.max_slippage`; a position in a halted instrument stays open with no `Fatal`; a partial fill leaves size open and the account due at the next view; an invalid plan is `Fatal`; a solvent account facing an empty book gives one `Open` per view; property test: outside class 3 books change only in 2.6 and 2.9, and each sample of 2.1 to 2.8 at `t` equals the books before `t`; replay equals live |
| XM3-12 | fund covers: `INSURANCE` falls by exactly the shortfall; positions and `X <= INSURANCE`: no draw, no ADL, `Open`; an account whose XYZ at liquidation value exceeds its derivative loss draws nothing; XYZ below one spot lot counts as zero; a flat debtor with sellable XYZ and an empty spot book: no draw, `Open`, and the draw at the pass where the XYZ is sold; fund exhausted: hand-checked `Y`, `Y'`, `N`, `N_all` and flows, the draw made after the closes and equal to `X - Y`, ranking with a tie broken by `AccountId` and with values near the 64-bit bound, an account in liquidation ranked last, two liquidating accounts on opposite sides with no other holder and an empty book closing against each other; lots against a bankrupt counterparty close at the mark, its debt is unchanged and `Y - Y_s` stays in the debt of `L`; ADL runs with unsellable or unsold XYZ held, and only the draw waits; the earmark: a second account cannot draw or budget the earmarked `X - Y`, the later draw of `L` uses it, and it is released on `Recovered`; a partly closed last counterparty; the cap: `Y - Y'` stays in `debt`, no top-up; fully allocated: `e` of `L` exactly zero after the draw; a flat debtor with an empty fund is `Uncovered` and is not due again; zero sum in USDC and positions summing to zero per instrument after every input |
| XM3-13b | the losing fill absorbed by long option credit, the credit sale and an option buy at its mark into `ReduceOnly` are refused; the admission figure is never below the post-fill need of any fill subset (brute force against post-fill collateral); a plain reduction of a naked position inside the scenario range passes in any state, one beyond it does not |
| XM3-13 | one linear position gives exactly the `linear-im/1` figures, with a mark that does not round evenly; a long option alone gives `im = 0`; a hedged pair is below the sum of its legs; a calendar spread pays `G`, at the `im` rate in `im` and the `mm` rate in `mm`, so `im > mm`; worst-scenario tie; resting orders, linear and option, buys and sells: the figure is never below brute force over fill subsets and equals it with both floors at zero; a flat account with a resting option sell pays `F_adm`; the ECON 11.2 required test restated; option scenario marks golden on both targets; the manifest pin |

Exit gate item 5 uses two declared variants of R-M3: in the first the
account ends flat with a debt the fund covers (`ClosedCovered`); in the
second the endowment is too small, so the plan stops at its budget and
ADL runs (`ClosedByAdl`). Both carry at least one `InsuranceDraw` entry,
the second at least one `Adl` entry, with equal hashes on both targets.

## Alternatives considered

- **A liquidation engine account** that takes the position over and
  works it in the market: needs a system account with positions and a
  quoting policy. Rejected for v1: the plan works the position in the
  book while the fund can pay, and ADL acts when it cannot.
- **The spot sale inside the margin-rs plan (N-MG2):** rejected; the
  rule is one order with no search, and margin-rs has no spot plan.
- **A basis scenario** in place of the floor `G`: it doubles the grid
  for the same protection.
- **ADL at the mark, with the loss charged as a separate transfer:** it
  is the socialised loss D5 rejected, limited to the ranked accounts.
- **Fee or liquidation-fee funding of `INSURANCE`:** a proposal of this
  ADR, not the owner's decision, and not adopted in v1. It would add a
  cause `LiquidationFee`.
- **Always close flat:** simpler than a target search under the
  portfolio rule; kept as the manifest value `liq.target = Flat`.
- **margin-rs reprices options itself:** it would need float kernels in
  margin-rs with goldens on both targets, a second copy of ECON 6.8.

## Consequences

Amendments, all in XM3-04 once this ADR has consensus:

| Document | Amendment |
|---|---|
| CORE 2.2 | the 2.9 row; rules 2, 4, 5 and 7 as in section 3; the closing paragraph on what the driver schedules |
| CORE 8.3, 10.2 | privileged orders and the slippage cap; cancel reasons `Liquidation` and `AutoDeleverage`; margin-rs and `thiserror` join the core set; the manifest fields `margin.rule`, `pm.*`, `liq.*`, `adl.max_shift`, `insurance.endowment_usdc` |
| ECON 2.2 | rule 4 extended to ADL closes; new rule 7 |
| ECON 10.1, 10.2, 10.5 | `INSURANCE` in use; causes `InsuranceDraw` and `Adl`; the fund endowment |
| ECON 11.1 to 11.3 | `in_liquidation`; the rule of section 6 replaces the 11.2 margin formulas; long options offset scenario losses, which amends "no margin credit"; XYZ is zero collateral and is sold by a liquidation (O1); 11.3 keeps XYZ haircuts only |
| ECON 14 | the 2.9 row and the sampling rule |
| ADR 0008, 0009 | X3 (b) is taken; the liquidation section of ADR 0009 is superseded, and its rounding rule stays for `linear-im/1` |

Code: XM3-10 the view and the adapter; XM3-11 sub-step 2.9, sections 2
to 4 up to the plan; XM3-12 the fund and ADL; XM3-13 section 6.

- The view of every account evaluates all scenarios at each mark
  instant. This cost is part of the D11 headroom the gate measures.
- **Cascade, accepted (O2).** An ADL closes a counterparty up to
  `adl.max_shift` off the mark and removes a position that may have
  been a hedge. It can push that account below `mm`, which makes it due
  at the next view. Agents must handle an `AdlClose`.
- Sub-step 2.9 runs at the mark instant, before any agent input at that
  instant, so a plan's first order can take the makers' bids from before
  a jump; that moves part of the loss from the fund to those makers. In
  the covered variant of R-M3 (XM3-20c) the first plan order sells 10
  lots at 1,029.59 against a mark of about 818.75.
- The fund is drawn for an account only once its sellable XYZ is gone:
  a debtor keeps no XYZ at the fund's expense (O1). Unsold XYZ never
  blocks ADL.
- If the margin-rs release with the scenario rule misses ADR 0013 in
  time, the D4 fallback applies: `margin.rule` names the ECON 11.2
  rule, the view reports the scenario figures as information, and the
  x-m3 plan records the deferral.
  The plan then runs with `liq.target = Flat` under that rule: closing
  flat needs no margin search, so no plan under the scenario rule is
  required, though N-MG2 must still cover options.
