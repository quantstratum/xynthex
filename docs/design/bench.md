# DES-BENCH: the reference benchmark

Status: proposed (X-M6 slice XM6-05). Pending the consensus of the
reviewers the owner names (plan section 3). Revised after the review of
!189 (coordinator decisions B1 to B3).

This document fixes the reference benchmark of X-M6 block 5 and gate
item 2: the scenarios (plan D8), where it lives (D9), the margin and the
baseline (D10), the market-maker-rs baseline roster and its slot rule,
the score, the seed sets, the training budget of the time box, the
result table and the size of its registry entries. It writes no code.

Sources: the X-M6 plan (`docs/plan/x-m6.md`, D8 to D10, slices XM6-05,
11, 17, 21, 24, 25, 26, section 6 items 1 to 3); DES-MARL
(`docs/design/marl.md`, sections 3 to 5, 7 and 8); ADR 0016
(`docs/adr/0016-rl-environment.md`), sections 5, 7, 12, 14 to 17;
DES-SCEN (`docs/design/scenarios.md`, sections 2 and 7); DES-METRICS
(`docs/design/metrics.md`, section 10); DES-REG
(`docs/design/registry.md`, sections 3, 4.2, 5 and 8); ADR 0006;
ADR 0011; the X-M5 plan section 6.1 (`nu`). A choice this document makes
is marked **new**.

## 1. Choices closed here

| Item | Choice |
|---|---|
| Scenarios (D8) | the five library scenarios of DES-SCEN 7, on the live process (XM6-14), one result row each |
| Policies | one trained policy per scenario: five training runs, five training blocks; the claim is per scenario specialisation (**new**) |
| Controlled agents | `A = 2` in training and evaluation, one account per agent (DES-MARL 3) (**new**) |
| Score | the sum of `account.net` over the two slot accounts (**new**) |
| ADR 0006 mode | exogenous (feedback off) for every benchmark run; the gate item 1 feedback run is a separate run with mode `linear-impact` (**new**) |
| Baseline placement | in process, `CrossPlatform`, on the same slots, accounts, endowment, latency, `think`, cadence and action mapping as the controlled agents, with a deterministic slot rule (section 4) |
| Baselines | `mm-grid`, `mm-depth`, `mm-adaptive` (exact `Decimal`); `mm-as` only from the XM6-26 release; no GLFT (section 5) |
| Margin (D10) | per scenario both: `m_bench = 2` times `nu_s`, and the paired condition on the same seeds, against the best baseline (section 6) |
| Seed sets | per scenario, `E_s`, `E'_s` (20 each), `U_s` (10) and an optional pilot set `P_s`, pairwise disjoint (section 7) |
| Attempts | one per scenario, declared before the first run; a failed row goes to the owner, no retry on new seeds (section 6) |
| Training budget | 1024 episodes per run, from a one hour time box (section 8) |
| Home (D9) | `xynthex-bench` reads the registry and builds the table; it never writes a tape (section 9) |
| Entry form | benchmark episode entries keep inputs, the results hash and a summary, not `results.xr`; baseline and tuning entries keep no tape; inside 512 MiB (section 10) |
| Gate store | training and tuning entries in a content addressed store outside git, on the M4 runner host, mirrored to the Linux runner; replayed at the exit commit and nightly (section 10) |

## 2. Scenarios and ADR 0006 mode

The benchmark scenarios are the five of DES-SCEN 7 (D8): jump crash, vol
spike, funding squeeze, expiry pinning, liquidity withdrawal. Each runs
on the live fundamental of XM6-12 with its occurrence condition (X-M5
plan 6.2) and its scenario block (DES-SCEN 6.2) unchanged, under the
options profile of DES-MARL 4 with `step_ns = 1 s` and `max_steps = 16`
(DES-MARL 5).

Every benchmark run, training, evaluation, baseline and tuning alike, is
exogenous: the ADR 0006 feedback term is present and off, which by
XM6-13 gives the hashes of a run without it (**new**). Why: a baseline
and a policy must be scored against the same fundamental path for a
seed; with feedback on the path depends on who trades, and a better
score could come from moving the fundamental instead of from quoting.

Gate item 1 still needs one training run with feedback on (plan D6). It
is a separate XM6-11 run on the jump crash scenario, mode
`linear-impact` in its block and manifest (ADR 0017), with the same
budget, `A = 2`, the impact coefficient `lambda`, the instrument kinds it reads and its cap as XM6-13 declares them, and its own control on `E` and `E'` of 10 seeds each for
the learning criterion of X-M5 6.1. It is not a benchmark row and has no
baseline.

## 3. Policies, agents and the score

- **One policy per scenario** (**new**). Five XM6-11 training runs, one
  per scenario, each with its own training block, control and noise
  floor. The claim the benchmark supports is therefore per scenario
  specialisation: a policy trained on a scenario beats the best tuned
  baseline on held out seeds of that scenario. It makes no claim that
  one policy handles all five, nor any claim across scenarios. A single
  policy would need a scenario mixture in one training block, which
  DES-REG holds as one scenario (`training.rs:91`), and would let one
  weak scenario hide behind four strong ones in training while D10 asks
  every row to pass on its own.
- **`A = 2`** (**new**) in every benchmark training and evaluation run,
  the minimum gate item 1 asks. Both slots run the same policy (DES-MARL
  7.3). Each slot has its own account (DES-MARL 3), declared by XM6-22
  for the library scenarios; every run of a scenario uses the same two.
- **Score** (**new**). The score of an episode is the sum over the two
  slot accounts of `account.net` (DES-METRICS 10, DES-REG 4.2), higher
  is better. A sum cancels any transfer between the two slots (a trade
  of slot 0 against slot 1 moves cash and position between them and
  leaves the sum unchanged but for fees), so two agents of one policy
  cannot score by trading with each other; and it is an exact `Decimal`
  with no division. DES-MARL 7.4 "scoring" records `sum(account.net)`
  and the two accounts (amended by this MR). Each slot's `account.net`
  and the figures of section 9 are reported beside it, never gated.
- **Score, amended by XM6-17d (the lead's decision).** On the library
  scenarios `account.net` is the revaluation of the slot's endowment
  (cash and 100 000 XYZ held on the spot lane) at the scenario's marks,
  millions on jump crash whatever the policy does, so the score of an
  R-FULL row is `account.trading_net`: `account.net` less that
  revaluation, `q_0 * (m_end - m_0)` of the endowment, read as the net of
  the endowment's lane (the spot instrument of the listing; its cash is on
  no lane). It counts every fill of the slot: no slot can fill on the
  spot lane (the options mapping quotes option series and hedges on the
  perpetual, a liquidation plan and an ADL close only derivatives), and a
  summary with a fill there is refused, so the score is never an
  approximation. A slot that never trades scores exactly 0. `account.net`
  stays valid where it is used.

## 4. How the baseline and the policy share the market

A baseline entry is an in process run of the same scenario and seed as
the evaluation it is compared with, tier `CrossPlatform`. It is not a
lockstep run, so its scenario hash and `RunId` differ from the
controlled run's (DES-REG 8); what is shared is declared and checked
instead.

### 4.1 Shared items

| Item | Rule |
|---|---|
| Agents | two baseline agents take the two slots: the same `AgentId`s, accounts, endowment and initial positions as the controlled agents |
| Latency and `think` | the profile descriptor of DES-MARL 3 |
| Cadence | a recurring timer of `step_ns = 1 s` with decisions at `b_j = t_0 + (j + 1) s + 0.25 s` up to `b_16 = t_0 + 17.25 s` (the quarter second offset is XM6-27's), as ADR 0016 section 3 and DES-MARL 5; no other decision trigger |
| View | the agent's delivered view only (CORE 5.3, 5.5): its feed, listings, index mark and account view at the decision; never core state |
| Mapping | the code of `xynthex-rl` that the lockstep agent uses, called in process: slot resolution (DES-MARL 4.1), the action mapping, known and pending rules, `max_commands`, the drop rule and the window cancels (ADR 0016 sections 5, 12), the hedge of ADR 0016 section 17 with the net delta of DES-MARL 4.4 |

**The decision offset (XM6-27).** The marks fall on the whole seconds and
the linear makers refill a side only on a mark, 2 ms after it. A decision
on the whole second saw a side that a sweep had emptied still empty: on
jump crash the levered account buys 10 perpetual lots, the maker's whole
ask, at `t_0 + k + 0.5 s`, so every buy of a slot was refused
(`NoOppositePrice`) before the crash. That is a timing artifact, not a
market condition, so the decisions sit `decision_offset = 0.25 s` after
the grid: a field of the controlled slots (`RFullControlled`), recorded in
the agents block (R-FULL config versions 10 and 11), so it enters the
scenario hash and the `RunId`; the library rows set
`rfull::LIBRARY_DECISION_OFFSET`. Why 0.25 s: the maker's refill lands at
`+2 ms` after the mark (the 1 ms report latency, then its order's 1 ms) and
the levered account's sweep at `+501 ms`; a quarter second is clear of
both. Half a second would race the sweep, and `+2 ms` would race the
refill. The lockstep and baseline hashes moved with it (no benchmark entry
was registered yet), and `perp_book.rs` (in `make gate`) asserts the
books below.

**Queue position, deliberately (XM6-27).** At `+250 ms` the slots' orders
(at `+251 ms`) reach the book after the maker's refill and ahead of the
levered buyer (`+501 ms`) in the event queue: the slots see and can take
the refilled side before that flow takes it. This ordering is chosen, not
incidental: it puts the policy and the baselines where a fast participant
stands between two marks, and it is the same for both, so it favours
neither.

**One sided books that remain (XM6-27).** At the offset decisions a policy
or a baseline still faces a one sided perpetual book where the scenario's
flow makes one, and that is part of the scenario:

| Row | Decisions (16, seed 11) | Why |
|---|---|---|
| jump crash | after the crash, every other decision has no bid | the levered account's liquidation sells take the bids between marks |
| funding squeeze | an ask missing at 13 and 14 | the squeeze's noise buys (1 lot each, 10 between two marks) lift the maker's ask |
| liquidity withdrawal | both sides empty at 5 to 7 | the scenario's withdrawal window |
| vol spike, expiry pinning | none | |

The baseline produces one action of the DES-MARL 4.3 space per decision;
from there on it is the policy's path. So a baseline can do nothing the
policy cannot, and sees nothing the policy does not.

**Where the baseline lives (amended by XM6-17a).** "The code of
`xynthex-rl`" is the options mapping that `xynthex-rl` re-exports from
`xynthex-agents` (`xynthex_agents::options`); the baseline agents (the
slot rule of 4.2, the mapping of 4.3 and the roster strategies) are in
`xynthex-agents` too, and a baseline run's R-FULL configuration names
them, so `reproduce` re-simulates the run with `xynthex-scenarios` alone
(DES-REG 9 as amended).

XM6-17 validates these items from the two manifests before an entry
enters a benchmark record, naming the item; XM6-24 lists them among the
scenario hash checks (`registry.md:586-593`).

### 4.2 The slot rule (**new**)

At each decision a baseline agent chooses one action, in this order:

1. **Hedge.** If the hedge cap of DES-MARL 4.4 (`|net delta|` in hedge
   lots, rounded toward zero) is at least the strategy's hedge trigger
   `h_trig` and the agent's previous decision was not a hedge, the action
   is kind `hedge` on the hedge lane. The size is the profile grid size
   capped as ADR 0016 section 17 says.
2. **Quote.** Otherwise the rotation order of the option slots is
   `(k, e, right)` ascending: strike rank first, then expiry rank, then
   call before put. The active set is the first `n_active` non empty
   slots in that order, `n_active = 4`, fixed and not tuned, declared in
   the baseline parameters of the benchmark group of the manifest
   (section 10.1) (named so as not to collide with `n_act` of ADR 0016 section 7). For
   every active slot the strategy computes its current bid and ask
   (section 4.3); a slot is eligible when the strategy gives at least
   one side for it, and a declined slot is skipped. Before quoting, if a
   window slot outside the active set holds known orders of the agent,
   the action is `cancel` on the first such slot in rotation order.
   Otherwise the action quotes, in this priority:
   - an eligible slot with no resting quote of the agent (known or
     pending), the first in rotation order;
   - else the eligible slot whose resting quote is furthest from the
     strategy's current price: the larger of the bid and ask distances
     in ticks between the resting price and the mapped current price; a
     side present on only one of the resting quote and the current
     price counts as the largest distance, so that slot is requoted
     first; ties by rotation order.
   The kind is `quote`, or `one-sided bid` or `one-sided ask` when the
   strategy gives one side only. A requote replaces, as ADR 0016
   section 5 does: a `Replace` per side with a resting order, within
   `max_commands` and under the known and pending rules and the drop
   rule (ADR 0016 sections 5, 12).
3. **Hold.** Only when no slot is eligible (no non empty slot, or the
   strategy declines every active slot), the action is `hold`.

**Amended by XM6-17c2 (the lead's decision).** An active slot for which
the strategy gives no side (no venue mark, no two sided touch, both sides
dropped or declined) and that holds known orders of the agent is
cancelled, the first such slot in rotation order, before any quote: a
strategy that gives no side leaves no orders.

The explicit `cancel`s are the one above, for a slot that left the
active set, and the one of a slot with no side; the window cancels of
DES-MARL 4.1 are added by the mapping as for the policy. A hedge is
never two decisions in a row, so a hedge that does not fill cannot
starve the quoting.

### 4.3 Strategy inputs and output mapping

For the quoted slot the strategy gets, from the delivered view only: the
reference price (the slot series' delivered venue mark), the agent's
delivered position in that series (inventory), the delivered book of
that series (depth and imbalance), the delivered trades of that series
since the agent's previous decision (trade flow), and the time from the
decision to the series' expiry instant. `sigma_delta` of the profile is
the volatility where a strategy needs one.

**As built (XM6-17c2).** A side that needs more than the widest grid
offset is declined, not clipped (the lead's decision: a clipped quote
rests at a price the strategy never asked for, as on a stale wide book).

**As built (XM6-17b).** The options action has one size head, so a quote
takes the smaller of the two sides' sizes. A strategy price is put on the
series tick by exact products, a bid down and an ask up, before its
offset from the mid is taken, after snapping it to 20 decimal places
(market-maker-rs multiplies a fraction of the reference back by the
reference, which can leave 1.1399...9 for 1.14). A side whose price is
negative is dropped, so the quote becomes one sided; it is not clipped. `mm-depth` follows the release
(`DepthBasedOffering::price_adjustment`, `tick_size` the series tick): one
tick inside the level at which the cumulative depth from the touch
reaches `target_depth`; `target_depth` binds only when the book reaches
it, and a shallower book joins its deepest level. `mm-adaptive` quotes
`AdaptiveSpread::bid_price` and `ask_price` of the venue mark at the
smallest grid size; its book imbalance reads the first 5 levels of each
side, and its trade flow the public trades of the series since the
previous decision (XM6-17b0). A baseline block may also name initial market orders each slot sends at
its first decision, before the slot rule (`initial`, XM6-17d; empty in the
gate): with 5 perpetual lots per slot on expiry pinning the hedge fires
and hedges the slots flat, a pinned run. The hedge of rule 1 needs a net delta of
at least one hedge lot: on the gate profile an option lot is 0.1 base
units and a perpetual lot 1, so it fires only once the option positions
net about 10 lots of delta, which the library runs at the gate points
did not reach in 16 decisions.

The strategy's bid and ask prices become offsets in ticks from the
observed mid, rounded away from the mid, so never tighter than the
strategy asked, and put on the grid: below the smallest grid
offset (a price at or through the mid) to the smallest, above the
widest the side is declined (amended by XM6-17c2; it was clipped to the
widest). Its size is
rounded down to the profile size grid; a side of size 0 is dropped, and
a quote with both sides dropped is `hold`.

## 5. The baseline roster

Every baseline is a market-maker-rs strategy from a release (ADR 0011:
no local copy), `CrossPlatform`, with its id, parameters and parameter
point hash in the manifest. Never a `SamePlatform` baseline in the gate.

| Id | Strategy (market-maker-rs 0.10) | Arithmetic | In the gate |
|---|---|---|---|
| `none` | no strategy: `hold` at every decision | none | yes |
| `mm-grid` | `strategy::grid` | exact `Decimal` | yes |
| `mm-depth` | `strategy::depth_based` | exact `Decimal` | yes |
| `mm-adaptive` | `strategy::adaptive_spread` | exact `Decimal` | yes |
| `mm-as` | `strategy::avellaneda_stoikov` | `ln` through `f64` today | only from the XM6-26 release that puts it on `libm` with no FMA, with cross architecture fixtures |
| `mm-glft` | `strategy::glft` | `f64` `exp`, `ln`, `sqrt` | not in X-M6 |

`none` is a reference row with no parameters and no tuning: it quotes
nothing and never hedges, so its score is what the endowment earns by
standing still. GLFT is left out (**new**): XM6-26 would have to port 16 sites of
`glft.rs` and its calibration, and the other four cover the inventory
skewed and the depth driven families. XM6-26 narrows to `mm-as`. If it
releases without `mm-as`, the roster is the three exact baselines and
nothing else changes.

### 5.1 Parameters and the 8 points

Each strategy has three tuned parameters at two levels each, so a full
`2 x 2 x 2` factorial of 8 points, in the order of the table with the
first parameter varying slowest and the low level first. Every other
parameter is fixed as the table says. Levels in ticks and lots are taken
from the profile grids (ADR 0016 section 12), so they move with the
profile and not with a free choice: "grid 2nd" is the second smallest
value of the grid, "grid 2nd last" the second largest.

| Id | Tuned: parameter (low, high) | Fixed |
|---|---|---|
| `mm-grid` | `grid_spacing` (offset grid 2nd, 2nd last); `base_size` (size grid smallest, 2nd); `max_position` (4, 16 times the smallest size) | `levels_per_side = 1`, `size_progression` none, `spacing_type` arithmetic, `h_trig = 1` |
| `mm-depth` | `target_depth` (size grid smallest, size grid 2nd last times 4); `max_exposure` (4, 16 times the smallest size); `h_trig` (1, 4) | `tick_size` the series tick |
| `mm-adaptive` | `base_spread` (offset grid 2nd, 2nd last); `orderbook_sensitivity` (0.5, 1); `tradeflow_sensitivity` (0.5, 1) | `max_adjustment` the widest grid offset, `h_trig = 1` |
| `mm-as` | `risk_aversion` (0.01, 0.1); `order_intensity` (1, 10); `h_trig` (1, 4) | `volatility` `sigma_delta`, `time_to_terminal_ms` the slot's time to expiry |

**Units (as built, XM6-17b).** Offsets and spacings are declared in
ticks, sizes, depths and positions in lots. market-maker-rs takes
`grid_spacing` (arithmetic spacing) and `base_spread` as fractions of
the reference price and `max_adjustment` as a factor, so each decision
converts them: spacing `= grid_spacing * tick / reference`, full spread
`= 2 * base_spread * tick / reference`, factor `= max(1, max_adjustment
/ base_spread)`, the widest offset the spread may reach.

`mm-depth`'s `target_depth` levels (as built, XM6-17b): the low level is
the smallest size, so that it binds on the books of the library
scenarios (one lot deep at the touch), and the high level the size grid
2nd last times 4. The depth leaves out the agent's own resting size
(decided by the lead in XM6-17c2): the view keeps its own orders' open
quantities, so its own quote never sets the level it quotes inside and
`mm-depth` does not step one tick further each decision. The exclusion is per
agent: the two slots still step inside each other's quotes until the
grid's smallest offset from the mid stops them, which is intended. The
own sizes come from the agent's execution reports and the level sizes
from its feed replica, each at its own latency (the report latency and
`LAT_MD`), so for a short while after a change the two can disagree; the
subtraction saturates at zero.

All levels are exact `Decimal`. The parameter names are market-maker-rs
0.10's; XM6-17 checks them against the release it pins, and a renamed
parameter is renamed here by that MR, not reinterpreted.

### 5.2 Tuning

The point used on `E_s` is the one with the best sum of scores over the
tuning set `U_s` (section 7); ties go to the first point. The tuning runs
are baseline runs of role `Tuning`. The benchmark record holds every
point, its `U_s` scores and the choice, so `verify --gate` recomputes
the choice from the recorded scores. A baseline is tuned on its own
seeds and the policy is only trained, which favours the baseline: the
side a benchmark should err on.

Size of the tuning: per scenario, 8 points times `|U_s| = 10` times the
4 tuned strategies (`none` is not tuned) is 320 runs, 1600 for five scenarios (1280 without `mm-as`).

## 6. Margin and verdict (D10)

Per scenario `s`, with every score rounded half to even to 6 decimals
and scaled by `10^6` to an integer, `n = |E_s| = 20`, `M = 100 *
m_bench`, all arithmetic checked `i128` and an overflow failing the gate
(as ADR 0016 section 7):

- **Best baseline.** `b*_s` is the roster member, `none` included, with
  the largest sum of scores over `E_s`; ties go to the first id in
  roster order. So the row beats `max(best baseline, none)`. `B_i` is
  its score on seed `i` of `E_s`, `B` the sum.
- **Noise floor condition** (D10). From the control: `S` on `E_s`, `S'`
  on `E'_s`, `V = n * Q - S * S` with `Q` the control's sum of squared
  scores on `E_s`; from the trained policy `T` on `E_s`; `d = T - B`.
  It holds when `d > 0`, `100 * d >= M * |S - S'|` and
  `10^4 * d * d * (n - 1) >= M * M * V`: the ADR 0016 section 7 test
  with the best baseline in place of the control. With `nu = 0`
  (`S = S'` and `V = 0`) it does not hold (ADR 0016 section 7).
- **Paired condition** (B1). `D_i = T_i - B_i` on the same seed `i` of
  `E_s`, `SD` their sum, `QD` the sum of `D_i * D_i`. It holds when
  `SD > 0` and `10^4 * SD * SD * (n - 1) >= M * M * (n * QD - SD * SD)`:
  the mean paired difference is at least `m_bench` standard errors of
  that mean.
- **Positive score.** `T > 0`: the trained policy's summed score over
  `E_s` is positive.
- **Row verdict.** The row passes when the three conditions hold.
  `m_bench = 2` for every scenario, declared in each training block
  before its run. Gate item 2 holds when all five rows pass. Each
  training run also meets the learning criterion against its own control
  (X-M5 6.1, gate item 1).

**One attempt.** Each scenario has one attempt, declared before its
first training episode: the training block, the seed sets and
`m_bench` are fixed and hashed into `training_ref` before any episode
runs. The evaluated policy is the policy at the end of the budget; no
checkpoint, no PPO parameter and no baseline point is chosen on `E_s` or
`E'_s`. If a pilot is needed to set PPO parameters, it runs on its own
declared pilot set `P_s` (section 7), its episodes are stored entries,
and its record is listed in the benchmark record.

**Negative result (time box).** A row that fails is stored as failed
with the same evidence; `verify --gate` recomputes it, and the exit goes
to the owner (plan section 6 item 2). A failed row is never rerun on new
seeds or with a longer budget; the failed record stays.

**Discarded attempt (owner decision, XM6-11).** The first set of the
six runs, at commit `6f2d131` with trainer `sb3-ppo-shared/1`, is
discarded and does not count as the one attempt of its rows. Its
evaluation took the argmax per head (DES-MARL 7.3 before trainer `/2`):
on vol-spike and funding-squeeze the control never filled, scored 0 on
every seed, and `add-training` refused the record for `nu = 0`; on
expiry-pinning and liquidity-withdrawal the trained policy scored
exactly 0 (it held). The owner chose a sampled evaluation (trainer
`sb3-ppo-shared/2`) and `nu = 0` as a negative result (ADR 0016
section 7), and a new attempt of all six. None of its records is in the
gate registry; its `training_ref` values:

| Run | `training_ref` | Outcome |
|---|---|---|
| jump-crash | `393ba401206f5a106ffeb0813f1820aa0b3294d65dbf71aecf8f9e4385143b2c` | recorded |
| vol-spike | `36606a9e9c3b7f9954844557a6d793f52a901fd0f2f06a0aecf43cdb6820d193` | refused, `nu = 0` |
| funding-squeeze | `9d4aeb17d5463e6ee26dfb43b246f356e0e53be811d860d74306ad06a94d3f68` | refused, `nu = 0` |
| expiry-pinning | `171db4ad97d1743e95598e6c2ac5ae4fe46bb10695923ebac7c5581a95a1d7a4` | recorded, trained 0 |
| liquidity-withdrawal | `dd389765763d36321060bea9ff23d7e97c9df579c601eb58e388aae9d3e450d4` | recorded, trained 0 |
| feedback-jump-crash | `f6054b5a1132e94d6d8793e3ddee65108f56b432b25d5d52f3f24627a57ee5d0` | recorded |

The second attempt declares new seed sets (every seed of the first plus
100000), so no seed of the discarded attempt is evaluated again.

**Second attempt (XM6-11).** At commit `1be0c7b` with trainer
`sb3-ppo-shared/2`, `A = 2`, 1024 training episodes each, no abort, on
linux-ref on 2026-11-26 (10:10 to 13:30, two lanes). Every record is
format 2 and added with `add-training`; the means are per evaluation
episode, `passed` is the learning criterion of ADR 0016 section 7
(`passed` false is a negative result, recorded):

| Run | Training id | `T` (trained, `E`) | `S` (control, `E`) | `S'` (control, `E'`) | `nu` | `delta_learn` | `passed` |
|---|---|---|---|---|---|---|---|
| jump-crash | `d8dfe269fc24639cfc9cc3ed4293ae4d78b43d9cece0fffa8aaf53833eae8223` | 102.643758 | -39.434191 | -34.614371 | 13.232770 | 26.465540 | true |
| vol-spike | `2e81c5f57fc0cb419b32ebed0ea0cac2b04f99a958fc740a4a18e95dfcaeeabf` | -0.054346 | -2.501333 | -2.451200 | 0.635183 | 1.270366 | true |
| funding-squeeze | `c8b2ed69f8c7251539dd5e0986908081f7cba31f15c9e49f904c7ed9d14b81d0` | -0.018140 | -0.323902 | -0.349234 | 0.073802 | 0.147604 | true |
| expiry-pinning | `3c7ddffe7c002269171e97a5bf1a8544a7c431a68e42b03f64097d7ea6335097` | -0.686018 | -3.677584 | -5.945612 | 2.268028 | 4.536056 | false |
| liquidity-withdrawal | `6493e69c7334e9277428b32cce89066a7044d7a81f460b9a472a2eff6a0a0d43` | -0.078737 | -0.106336 | -0.189848 | 0.083511 | 0.167022 | false |
| feedback-jump-crash | `bbc3022f43ece998cce575c68e00759df11a8688c411b93df093591b614d05cc` | 301.396364 | -4.081222 | -25.908918 | 21.827696 | 43.655392 | true |

Each run has its own registry and store on linux-ref, at
`<work>/xm6-11-t2/runs/<run>/registry` and
`<work>/xm6-11-t2/runs/<run>/store` (`registry verify`
passes on each); the log is `runs/<run>.log`. The records are added as
recorded (`C_s = 1be0c7b`), not recorded again, in the gate MR (XM6-21),
with the store.

**Exit gate result (XM6-21).**

**Exit gate X-M6: NO cumplido (0 de 5 filas baten D10); X-M6 cerrado con resultado negativo por decisión del owner, 2026-11-26.**

Benchmark record `b6b044d53a8bff0a02487962b7971af6be4e9406d21db6fff8d48be932565c0d`, made with `bench row` and `bench submit` using the XM6-11 second attempt build (`1be0c7b`, the same core fingerprint and `Cargo.lock` as the training records), on linux-ref on 2026-11-26. `m_bench = 2`. Means are per evaluation episode on `E_s` (`n = 20`), and the margin is `2 * nu` (section 6.1):

| Row | `T` (trained) | Best baseline (mean) | `d = T - B` | Margin `2 * nu` | Noise floor | Paired | `T > 0` | Beats |
|---|---|---|---|---|---|---|---|---|
| jump-crash | 102.643758 | mm-depth, point 2: 73.315889 | 29.327868 | 26.465540 | holds | fails | yes | no |
| vol-spike | -0.054346 | none: 0 | -0.054346 | 1.270366 | fails | fails | no | no |
| funding-squeeze | -0.018139 | none: 0 | -0.018139 | 0.147604 | fails | fails | no | no |
| expiry-pinning | -0.686018 | none: 0 | -0.686018 | 4.536056 | fails | fails | no | no |
| liquidity-withdrawal | -0.078737 | mm-grid, point 4: 0.002281 | -0.081019 | 0.167022 | fails | fails | no | no |

- jump-crash beats the margin in mean but fails the paired condition (DES-BENCH 6, B1): the spread of `D_i` over the same seeds is too wide, so the row fails.
- On vol-spike, funding-squeeze and expiry-pinning the best baseline is `none` (score 0): every market-maker-rs member scores negative. On liquidity-withdrawal mm-adaptive ties mm-grid, and mm-grid wins by roster order.
- Chosen points (mm-grid / mm-depth / mm-adaptive): jump-crash 4 / 2 / 4; vol-spike 4 / 4 / 2; funding-squeeze 4 / 4 / 4; expiry-pinning 4 / 4 / 0; liquidity-withdrawal 4 / 4 / 4.
- The benchmark record's learning criterion is true for jump-crash, vol-spike and funding-squeeze and false for expiry-pinning and liquidity-withdrawal (section 6.1).

The rows ran on copies of the six training registries. The copies were merged by hand into one gate registry and store, with no entry or blob conflict, and `registry verify` passes (730 entries, 7344 stored). `gate.txt` is left empty, so `verify --gate` does not run yet. Paths on linux-ref, under `<work>/xm6-21b-runs/`:

- `gate/registry`, `gate/store`: the merged gate registry and store, and the benchmark record under `gate/registry/benchmark/`;
- `gate/MERGE.txt`: what was copied from each source;
- `<row>/{registry,store,work}`: the per row copies and `bench row` work directories; `fb-copy-{registry,store}`: the feedback run copy;
- `logs/<row>.log`, `logs/merge.log`, `logs/verify.log`, `logs/submit.log`, `logs/verify-gate.log`.

## 7. Seed sets

Per scenario, declared in the training block before the run:

| Set | Size | Use |
|---|---|---|
| `E_s` | 20 (`n_eval`) | trained, control and every baseline |
| `E'_s` | 20 | control only, for `nu_s` |
| `U_s` | 10 | baseline tuning only (section 5.2) |
| `P_s` | declared, may be empty | pilot runs only |
| training | `pool_seed_s`, rule `xynthex-rl/2 host-episode-seed` (ADR 0016 16.3) | training episodes |

The explicit sets are pairwise disjoint and disjoint from every run seed
the training rule yields for `episode_index < 128` on the 8 instances,
which validation checks by computing that set in advance (DES-MARL 7.2).
The five scenarios and the feedback run take independent sets.
Evaluation runs use rule `host-direct` with role `Trained`, `Control` or
`NoiseFloor`; baseline and tuning runs are in process.

## 8. Training budget

Each training run, the five benchmark runs and the feedback run,
declares `instances = 8` and `episodes_per_instance = 128`: 1024
episodes, at most `8 * 2 * 128 * 17 = 34816` SB3 timesteps (DES-MARL
7.2) (**new**).

**Where 1024 comes from.** A time box of one wall hour per run on one
reference host. At the XM6-04 threshold (B4 median 1.0, the run at least
as fast as real time), an 18 s episode takes at most 18 s of simulation,
so 8 instances give `8 * 3600 / 18 = 1600` episodes an hour. Lockstep
round trips, Python and the PPO updates are assumed to cost at most half
again, leaving about 1066, rounded down to a power of two per instance:
`8 * 128 = 1024`. Six runs then take about six hours; the evaluations,
baselines and tuning are a few hundred episodes more.

The episode count binds, not the hour. The run stops by the DES-MARL
7.2 rule, and the episodes ended by `close()` are reported apart.
Aborted episodes (ADR 0016 16.2) count toward the budget and are
reported apart. Wall hours, the host and its load are reported in the
benchmark record and enter no hash and no verdict; XM6-11 and XM6-17
measure them. The budget is the same for every run, so no row buys a
pass with more episodes than another.

## 9. The result table and `xynthex-bench`

`xynthex-bench` (D9) reads the registry, never writes a tape, and is an
agent crate under the bans of `docs/ci.md`. The baseline and tuning runs
are written by `xynthex-cli` from an R-FULL configuration with the
baseline block (10.1, as built by XM6-17b); the agents run in `xynthex-agents` (4.1 as
amended by XM6-17a). It builds one table from the
benchmark record (XM6-24) alone:

| Column | Content | Cites |
|---|---|---|
| scenario | DES-SCEN id and scenario hash | the scenario line of `gate.txt` |
| baselines | per roster member: sum and mean over `E_s`, the chosen point | each episode's `entry_id`, the tuning entries |
| control | sums over `E_s` and `E'_s`, `nu_s` (rounded, reported only) | each episode's `entry_id` |
| trained | sum over `E_s` | each episode's `entry_id`, the training record id |
| margin | `m_bench`, `d`, `SD`, `T > 0`, the three conditions, the verdict | the benchmark record id |
| figures | per entry: PnL decomposition, adverse selection, fill ratio, parity deviation (DES-METRICS 3 to 6) | the entry's summary (section 10.1) |

**As built (XM6-17c).** `xynthex-bench` builds each gate member of the
training block (`member`: the 8 points of 5.1 from the profile grids,
their hashes, the fixed parameters and `n_active`), the baseline
configuration and benchmark group of a point (`baseline_config`,
`group`: its fixed parameters carry `step_ns` and `max_steps`, and the
group the options mapping's `SpecId`), and renders the table from a
benchmark record with each baseline entry's DES-METRICS figures per slot
account from its `summary.xr` (`render`, `entry_figures`: the PnL
decomposition of all lanes, the signed markout at the first horizon,
the fill ratio by count, the largest parity deviation); the
options gate grids have four values so that "2nd" and "2nd last" differ.
`xynthex bench baseline --scenario --member --point --role --training-ref
--seed <run-dir>` writes one baseline or tuning run with the controlled
agents' descriptor on the two slots, ready for `registry add --form
tapeless`, which `reproduce` re-simulates.

**As built (XM6-21a).** `xynthex bench row <scenario> --training <id>
--registry <dir> --store <dir> [--work <dir>] [--jobs <n>]` builds one
row from its training record (a format 2 block with `bench`, read with
the checks of DES-REG 4.3 and 7, then refused before any run where
`add-benchmark` would refuse it, or when its evaluations were built with
another core fingerprint or `Cargo.lock`): each tuned member of the block's roster
at each of its 8 points on `U_s` (role `Tuning`, stored entries), the
point of 5.2 by `xynthex_registry::bench::choose` over their scores, then
every member (`none` at point 0) at its point on `E_s` (role `Baseline`,
repository entries), each run added `--form tapeless`. It writes the
row's `benchmark-input.xm` to `<work>/rows/<scenario>/` and the runs to
`<work>/runs/`; rerun after an interruption, it does not simulate a
sealed run of the same configuration, group and build again, and finds
its entry unchanged. `xynthex bench submit <work> --feedback <training-id>
--registry <dir> --store <dir>` gathers the rows into
`<work>/benchmark-input.xm` with the gate item 1 feedback record and adds
it with `add-benchmark`. The exit gate's commands are in `docs/ci.md`
("The benchmark rows").

A cell that aggregates names the benchmark record id and the entries it
sums; a cell of one episode names its `entry_id`. A number no entry
carries is not printed. The table is rendered as text and as `xenc`; the
second is what `verify --gate` compares.

## 10. Entries and the store limits

### 10.1 The benchmark entry form (DES-REG 3.1 and 3.3 amendment)

Applied by XM6-24 as "DES-REG amendment B (DES-BENCH 10.1)":

- **Benchmark episode entry** (roles `Trained`, `Control`, `NoiseFloor`
  of a benchmark or feedback run, and `Training`). It keeps
  `manifest.xm`, `inputs.xt`, `index.xt`, `entry.xm` and a summary file
  `summary.xr`; it keeps no `outputs.xt` (as today) and no `results.xr`.
  The record keeps `results_hash`, the BLAKE3 of the full `results.xr`
  that `add` computed. `summary.xr` holds, framed `xenc/1` and exact
  `Decimal`, the DES-METRICS 10 frames: kind 1 (header); kind 2 for
  each slot account (the role totals of the quoted, hedge and all
  lanes with their attribution, fills and orders; the account
  transfers, net and ledger net; the residuals; the fill quality per
  horizon and the resting and never rested orders); kind 3 for every
  parity chain; its hash is in `files`. `verify` checks the
  files and their hashes only; `add` and `reproduce` replay the tape to
  `output_hash`, recompute `results.xr`, compare its hash with
  `results_hash`, rederive the summary and compare it byte for byte
  (DES-REG 12.3). DES-REG 3.1 "results" then reads "`results.xr`, or
  for a benchmark episode entry `results_hash` and `summary.xr`"; DES-REG
  3.3 gains the summary layout.
- **Baseline and tuning entry** (in process, `CrossPlatform`). It keeps
  `manifest.xm`, `entry.xm` and `summary.xr`, and no tape: `reproduce`
  re simulates it from the manifest to `input_hash` and `output_hash`,
  its baseline agents named by the R-FULL configuration and run by
  `xynthex-agents` (4.1 as amended by XM6-17a)
  (plan section 6 item 3 already re simulates every baseline) and then
  checks `results_hash` and the summary as above (**new**).
- **What `verify --gate` reads.** At the head, `verify --gate` checks
  the files and hashes of baseline and tuning entries and reads their
  scores from `summary.xr`, with no re simulation. Those scores are
  validated by `reproduce` at the entry's commit, which re simulates
  and rederives the summary; so the gate verdict depends on the
  `reproduce` result of every such entry (XM6-25 row). Plan section 6
  item 3 is amended in this MR: baseline and tuning entries are re
  simulated, not replayed.
- **Role and `training_ref`** (m3). A baseline or tuning run has no
  lockstep group, so XM6-24 adds a benchmark group to its manifest:
  role `Baseline` or `Tuning`, the `training_ref` of the scenario's
  training block, the baseline id, the parameter point and its hash,
  and the fixed baseline parameters (`n_active`).
  `entry.xm` copies role and `training_ref` from it as it does from the
  lockstep group (DES-REG 3.2). The group enters the manifest hash and
  never the scenario hash (DES-REG 8).

**The baseline block (as built, XM6-17b).** `RFullConfig::baselines`:
the roster id, its parameters by name (the point's tuned levels and the
fixed ones, `n_active` and `h_trig` among them; ascending by name) and
the slots' `max_commands` and `max_steps`. It is valid only with
`RFullConfig::controlled`,
whose slots, accounts, decision step, latency and `think` the baselines
take unchanged. It is written in the agents block at R-FULL config
version 11 (`RFULL_CONFIG_SCHEMA_BASELINE`, 9 before XM6-27: version 10's
blocks followed by the baseline record), so it enters the scenario hash and the `RunId`; a
configuration without it writes the bytes it wrote before. The run
(`xynthex_scenarios::baseline_run`) drives the lockstep R-FULL engine in
process, the baselines of `xynthex_agents::baseline` deciding on each
slot, and is written `Afap`, `CrossPlatform`, with no lockstep group
(`run_files::write_rfull_baseline_run`); `resim_into` reruns the same
loop. The baselines act at `b_0` to `b_(max_steps - 1)` and the run ends
at `b_(max_steps)` with the lockstep end `Truncated`, at the instant the
environment truncates a policy episode (`b_(max_steps)` plus 1 ns);
replay accepts that early stop for a run with a baseline block, as for a
lockstep run. `RFullConfig::validate` refuses a block whose parameters
`BaselineSpec::from_params` refuses (unknown roster, a missing, extra,
unsorted or repeated name, `n_active` other than 4), or with
`max_commands` or `max_steps` 0. Since `controlled` is set, feed 0 follows every listed instrument
and carries the public trades, as for the policy (XM6-17b0).

### 10.2 Sizes inside 512 MiB

On `main` a library golden is about 5.9 MiB: `outputs.xt` 3.1 MiB,
`results.xr` 2.0 MiB, `inputs.xt` 0.8 MiB, manifests about 15 KiB. The
estimates below take a benchmark episode entry as 1.0 MiB (inputs with
the controlled commands, index, manifests, summary) and a baseline entry
as 0.1 MiB; XM6-17 measures both and records them beside the table.

| Repository content | Entries | Estimate |
|---|---|---|
| `registry/` on `main` today (X-M5 gate, goldens) | 69 | 38 MiB |
| XM6-14 live process goldens (full form, with `outputs.xt`) | 5 | 30 MiB |
| benchmark evaluations: trained and control on `E_s`, control on `E'_s` | `3 * 20 * 5 = 300` | 300 MiB |
| baselines on `E_s`, with `mm-as` and `none` | `5 * 20 * 5 = 500` | 50 MiB |
| feedback run evaluations (`|E| = |E'| = 10`) | 30 | 30 MiB |
| total | 904 | 448 MiB |

**Measured (XM6-17d2).** `make bench-sizes` measures the entries of the
benchmark end to end (five rows, real records; linux-ref, `1b5c071f`, tree equal to the head but documentation): two runs
give the same report byte for byte on linux-ref.

| Entry form | Measured, mean | Estimate | Files |
|---|---|---|---|
| benchmark episode (210 in the registry, 7 stored) | 0.49 MiB | 1.0 MiB | `inputs.xt` 0.29 to 0.75 MiB, `summary.xr` 0.057 to 0.064 MiB (about 0.03 MiB a slot account), manifests 0.015 MiB |
| baseline or tuning, tapeless (200 in the registry, 120 stored) | 0.105 MiB | 0.1 MiB | `summary.xr` 0.049 to 0.103 MiB, manifests 0.015 MiB |
| full form, a library scenario (5) | 5.0 MiB | 5.9 MiB | `outputs.xt` 2.0 to 3.0 MiB, `results.xr` 1.9 to 2.5 MiB |

The episodes of the end to end are scripted on the perpetual only, so
the planning figure for a benchmark episode stays 1.0 MiB until XM6-11
measures trained policies (an upper bound from these runs: the largest
`inputs.xt`, 0.75 MiB, plus two summaries of 0.105 MiB). With the
measured means the table above is: benchmark evaluations
`300 * 0.49 = 147 MiB` (estimate 300), baselines `500 * 0.105 = 53 MiB`
(estimate 50), feedback evaluations `30 * 0.49 = 15 MiB` (estimate 30),
a total of 283 MiB against 448.

Headroom over the estimate is 64 MiB, 12.5 % of 512 MiB; over the
measured total it is 229 MiB. Gate entries stay repository
entries, so `registry:reproduce` replays and re simulates them on both
targets per pipeline. If the measured sizes take the total over 480 MiB
(about 94 %), the remedy is an MR with consensus to this table that
retires superseded X-M5 gate entries or shrinks the summary; never
`n_eval` below 20, never a stored evaluation or baseline entry, and
never a limit above 512 MiB.

### 10.3 The gate store

Training episodes (five benchmark runs and the feedback run: `6 * 1024 =
6144` entries, about 6 GiB in the 10.1 form), tuning runs (1600 entries,
about 160 MiB) and pilot runs are stored entries in the gate store:

- a content store of DES-REG 5, outside git, on the M4 runner host and
  mirrored to the Linux runner host; both `registry:reproduce` jobs read
  it at a declared path;
- the benchmark record holds the store root hash (BLAKE3 over the sorted
  `(entry_id, entry hash)` list of its stored entries); `verify --gate`
  checks it, and a missing or altered stored entry fails the gate, as a
  missing repository entry does;
- replay of stored entries runs at the exit commit (XM6-21) and in a
  nightly job, not per pipeline; XM6-17 measures that replay time on
  both hosts and records it;
- the per pipeline `verify --gate` does not need the store: it checks
  repository entries and the recorded root hash only; the exit and
  nightly runs check the stored entries themselves.

This amends DES-REG 5 "a stored entry is never a gate entry" for these
three kinds only.

**Measured (XM6-17d2).** `make bench-times` reproduces the end to end's
entries one at a time (`reproduce`, its `verify` included):

| Host | Commit | Episode, stored | Tuning, stored | Episode, repository | Baseline |
|---|---|---|---|---|---|
| linux-ref (Linux, 16 cores, load 5 to 15, not quiet) | `1b5c071f`, tree equal to the head but documentation | 2.90 s | 3.84 s | 1.75 s | 3.75 s |
| M4 (macOS, quiet host rule, W1 06:20 UTC+1) | `e85f4bf5`, a local commit of this branch with the same reproduce path; W1 is not repeated | 1.25 s | 1.56 s | 0.79 s | 1.56 s |

The end to end's store holds 7 episodes, 120 tuning runs and their 330 blobs in 25.3 MiB (episodes 0.50 MiB each, tuning runs 0.105 MiB, blobs 9.2 MiB, 0.072 MiB an entry); at that rate the 10.3 store
(`6144` training episodes, `1600` tuning runs) is about `6144 * 0.50 = 3.0 GiB` of episodes, `1600 * 0.105 = 168 MiB` of tuning runs and `7744 * 0.072 = 0.55 GiB` of blobs, against
the estimates of 6 GiB and 160 MiB. Its nightly replay is
`6144 * 1.25 + 1600 * 1.56`, about 2.8 h serial on the M4, and `6144 * 2.90 + 1600 * 3.84`, about 6.6 h serial,
on linux-ref (an upper bound: a loaded host). It needs parallel runs: the
proposal (not built here) is 4 parallel jobs on Linux and 2 processes
inside one job on the M4 (its runner takes one job at a time), each a
fixed slice of the sorted stored ids, about 1.7 h a job on linux-ref and 1.4 h on the M4.

### 10.4 Per pipeline cost

**Measured (XM6-17d2).** The per pipeline replay of 330 episode
entries and re simulation of 500 baselines is `330 * 1.75 + 500 * 3.75`, about 41 min, serial on linux-ref
(an upper bound: a loaded host), and `330 * 0.79 + 500 * 1.56`, about
17 min on the M4 (table of 10.3): inside the 3 h timeout, so neither
parallel runs nor a subset are needed.

**The check job (XM6-27, XM6-17d2).** `check:linux-x86_64` ran 71 to
115 min alone (median about 81, pipelines 8993 to 9041), of which 86 of
92 min (job 32231) were `cargo test --workspace`, its binaries run one
after another; beside the end to end it passed 2 h (three timeouts), and
with the R-FULL tests of XM6-27 it was cut at 7500 s twice (pipeline
9049). XM6-27 gave it a provisional 3 h. XM6-17d2 splits it: the check
job keeps fmt, clippy, doc and the gates (`make ci-check`, 1 h), and
three `test-shard` jobs (2 h each, for a cold build and about 30 min of
tests) run the tests in parallel, `make test-shards-check` proving their
union is the workspace; the end to end needs all four.
`check:macos-aarch64` still runs the whole `make ci` on the one job
runner of the M4, with the 3 h timeout.

Measured on pipeline 9079 (`f44bc14a`, the shared Linux runners): check
4.2 min, shards 30.4, 41.3 and 60.6 min, the end to end 20.8 min after
them; the Linux check and tests take 61 min of wall time against 81 to
125 before. Shard 3 (then every crate but xynthex-scenarios and
xynthex-cli) came out heavier than its estimate from the one binary at a
time run of pipeline 9047, so xynthex-rl moves to shard 2.

Per target, a pipeline replays about 330 episode entries (the 300
benchmark and 30 feedback evaluations) and re simulates 500 baseline
entries (400 without `mm-as`). XM6-17 measures that cost on both hosts. If it exceeds the 3 h
job timeout, entries run in parallel; if still over, the pipeline runs
a declared subset (every scenario and role represented, chosen by a
rule fixed in the job, not by result) and the rest runs nightly.

## 11. What other slices take from here

- **XM6-11:** five benchmark training runs and the feedback run of
  section 2; `A = 2`; the budget of section 8 with its reporting; the
  seed sets of section 7; one attempt; scoring `sum(account.net)`;
  `m_bench = 2`; training entries in the gate store.
- **XM6-17:** the roster, the slot rule and the 8 points of sections 4
  and 5 in process through the `xynthex-rl` mapping; the section 4.1
  checks; the tuning on `U_s`; the table of section 9; the measured
  entry sizes of 10.2 and replay times of 10.3.
- **XM6-24:** the benchmark record (five scenarios, two accounts, the
  roster, the points and `U_s` scores, the choice, `P_s`, the store
  root hash, the table); amendment B of 10.1; the benchmark group;
  the gate store of 10.3; the section 4.1 checks. The 512 MiB limit
  stays.
- **XM6-25:** `verify --gate` recomputes `b*_s`, both conditions of each
  row, and the tuning choice; vacuity checks: a missing scenario,
  baseline, point, seed, evaluation, tuning or stored entry fails;
  `reproduce` covers the summary form and the store.
- **XM6-26:** only `mm-as`; GLFT is not needed.
- **XM6-21:** gate item 2 is the table of section 9 with five passing
  rows, or the recorded negative result of section 6; the store replay
  of 10.3 at the exit commit.

## 12. Alternatives considered

- **One policy for all five scenarios.** Rejected: a scenario mixture
  in one block, one control and one budget for five rows (section 3).
- **Baselines in lockstep, as controlled agents.** They would share the
  scenario hash, but a lockstep run is `External` and could not be re
  simulated (gate item 3). Rejected for in process runs that call the
  same mapping code (section 4).
- **A strategy chosen slot per decision by its own logic.** Rejected:
  the five strategies have no common notion of which series to quote,
  so the fixed slot rule of 4.2 keeps them comparable.
- **Untuned baselines.** A weak point would make the margin easy.
  Rejected (section 5.2).
- **Benchmark with feedback on.** Rejected (section 2).
- **A mean score over agents.** It ranks as the sum for fixed `A` but
  needs a `Decimal` division. Rejected.
- **Noise floor condition alone.** It compares sums and ignores that the
  trained policy and the baseline face the same seeds; the paired
  condition uses that and catches a margin carried by a few seeds.
  Both are required (B1).
- **Full `results.xr` per entry and a 1536 MiB limit.** Rejected (B2):
  the results file is recomputable from the tape, so storing its hash
  and a summary keeps the evidence and fits 512 MiB.
