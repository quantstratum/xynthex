# DES-MARL: the multi-agent and Python environment

Status: proposed (X-M6 slice XM6-02). Pending the consensus of the
reviewers the owner names (plan section 3).

This document fixes how the environment of ADR 0016 is seen from Python
and by several learners at once: the PettingZoo parallel API (plan D3),
the Gymnasium single-agent view, the spaces of the options quoting agent,
`step_ns` over the library scenarios, the reward per agent, and the
released trainer of D4 (N-PY1) with its training block. It writes no
code. The packaging rule of D2 is applied by XM6-09a; this document only
names what the package must expose.

Sources: the X-M6 plan (`docs/plan/x-m6.md`, D1 to D4b, slices XM6-07,
09a, 09b, 10, 11, 22, 23, 26); ADR 0016 (`docs/adr/0016-rl-environment.md`),
sections 3 to 7, 12 to 17; DES-LOCK (`docs/design/lockstep.md`);
DES-SCEN (`docs/design/scenarios.md`, section 2); ECON 3.7 and 3.9;
ADR 0011. A choice this document makes is marked **new**.

## 1. Choices closed here

| Item | Choice |
|---|---|
| Python surface | `xynthex-rl-py` exposes a PettingZoo `ParallelEnv` for `A >= 1` and a Gymnasium `Env` for `A = 1`, both over the pool wrapper of ADR 0016 16.5, never over a bare `HostPool` |
| Decision schedule | every controlled agent of a profile has the same recurring timer `step_ns` and no other decision trigger, so every batch holds every live controlled agent (**new**) |
| Options agent action | one instrument head over a declared window of relative series slots, then the M4-01 kind, offsets and size heads (section 4) |
| `step_ns` | 1 s on the library scenarios, `max_steps = 16` (section 5) |
| Reward | ADR 0016 section 6 per agent over its own account; no team reward (section 6) |
| Trainer (N-PY1) | Stable-Baselines3 PPO with one policy shared by all controlled agents, over a `VecEnv` of `xynthex-rl-py` on the one pool wrapper: IPPO with parameter sharing (section 7) |
| Run tier | `External` for every run with a controlled agent, training and evaluation alike (CORE 5.6, ADR 0016 section 1) |

## 2. The Python surface

### 2.1 What the wrappers sit on

`xynthex-rl-py` holds no logic of its own beyond the wrappers (plan
section 2). Each Python environment owns one pool wrapper of ADR 0016
16.5, so the refusal resend of 16.2, the policy hash board of 16.5 and
the refusal of `SameStep` of 16.4 hold from Python exactly as from Rust.
The `HostEnvironment` ids are those of 16.1: `xynthex/Lockstep1-v1` for
one controlled agent and `xynthex/Lockstep2-v1` for two over the M4-01
profile, and (amended by XM6-10c, ADR 0016 section 19)
`xynthex/Options1-v1` and `xynthex/Options2-v1` for the options quoting
agent of sections 4 to 6, and (ADR 0030) `xynthex/Execution1-v1` for one
agent working a parent order. `xynthex_rl_py::Config` selects the
environment and its scenario: a library row on the live process
(XM6-14) with the feedback of XM6-13. X-M6 needs no other width; a
further id is an amendment of 16.1.

### 2.2 PettingZoo parallel (D3)

- **Agents.** `possible_agents` is the list `"agent_<i>"` for slot `i`
  from 0, slot `i` being the `i`-th controlled `AgentId` ascending (ADR
  0016 section 7). The names are fixed per profile (D4b: no spawn, no
  leave).
- **`reset(seed)`.** One wrapper reset of one instance. The seed rule is
  that of the pool's role (16.3): `host-episode-seed` in training,
  `host-direct` in evaluation. It returns the observation of every agent
  at `b_0` and an info dict per agent; no reward.
- **The batch is the step.** A lockstep batch at `t = b_j` holds the
  controlled agents with a decision delivery at `t` (DES-LOCK 2). With
  the schedule rule of section 1, that is every agent in `agents`, so a
  parallel `step(actions)` takes exactly one action per agent in
  `agents`, as the PettingZoo parallel API requires, and maps to one
  wrapper step. The `Mixed` turn mode of 16.1 stays the Rust contract;
  the Python view relies on it being all agents at every `b_j` in X-M6,
  and the wrapper raises a typed error if the acting set of a batch is
  not every agent in `agents` (a configuration fault, never a refusal).
- **A missing or extra key** in `actions` is an error raised before the
  wrapper is called (nothing submitted, as an action outside the space,
  ADR 0016 section 15).
- **Outputs.** Per agent: the observation of its decision delivery at
  `b_(j+1)`, its reward (section 6), `terminations` and `truncations`
  from the flags of ADR 0016 section 3, and an info dict that carries
  the step info (`MappingInfo`: dropped commands, skipped hedges,
  unquoted sides, refusal); on the options ids also the options
  mapping's fields (`instrument`, `empty_slot`, `window_cancels`,
  `commands`; ADR 0016 section 19).
- **Episode end.** Termination is per run: the episode ends `Terminated`
  when any controlled account is in `Default` (ADR 0016 section 13), so
  every agent gets `terminations = True` in the same step. Truncation at
  `max_steps` is also simultaneous, since every agent decides at every
  `b_j`. After either, `agents` is empty, as the parallel API expects;
  no agent ever leaves alone. An aborted episode ends truncated, with
  `aborted` and `abort_code` in every agent's info; an aborted reset
  raises `AbortError` (ADR 0016 16.2).
- **Refusals.** A refused action (ADR 0016 section 15) is resent by the
  wrapper with `Hold` (16.2), so `step` returns normally; the refused
  agent's info carries `refused` with its reason. A refusal never raises
  (XM6-09b).

### 2.3 The Gymnasium single-agent view

For `A = 1` the package also exposes a `gymnasium.Env` over the same
wrapper: `observation_space` and `action_space` are those of slot 0
(`Box` of `float32` and `MultiDiscrete`), `reset(seed)` and `step(action)`
as in 2.2 without the per agent dicts, and the step info in `info`. It is
not a wrapper over the PettingZoo view; both call the pool wrapper
directly, so `check_env` and the PettingZoo parallel API test (XM6-09b)
test the same Rust path. A Gymnasium view of `A >= 2` is refused: one
policy per agent is the PettingZoo case.

### 2.4 Roles and the API tests

The role of a pool is a field of its `Config` (16.5). Training and the
four evaluation roles keep the rules of 16.3 and 16.5: a reset needs a
policy hash for every controlled agent, and an evaluation reset needs a
seed of `E` or `E'`. The role `None` (ADR 0016 section 17) writes no
registry entry and is the default of the Python constructors: its
`reset(seed=None)` takes the next `episode_index` of the pool seed (rule
`host-episode-seed`) and a reset with no hash set records the zero hash.
PettingZoo `parallel_api_test` and Gymnasium `check_env` run on role
`None`, so their unseeded and unhashed resets pass without weakening any
registry role.

### 2.5 Determinism seen from Python

Nothing in Python reaches the core but the action rows, which are
integers. The evidence is the replay of the tapes (D4, ADR 0016 section
8); Python, the trainer and its `float32` arithmetic are outside every
hash. XM6-09a's acceptance (one Python episode gives the tape hashes of
the same actions from Rust) is the check that the wrappers add nothing.

## 3. The multi-agent run

- **Profile.** One profile per run; every controlled agent has the
  profile's spaces, step and descriptor (latency, `think`). Different
  profiles per agent are not in X-M6 (**new**): the shared policy of
  section 7 needs homogeneous spaces.
- **Accounts.** Each controlled agent trades on its own account, declared
  by XM6-22 for the library scenarios (today R-M2 has agent 3 on the
  noise trader's account, ADR 0016 section 13). Two controlled agents
  never share an account.
- **Order within a batch.** Commands of a batch are submitted in slot
  order, each agent's in the order of ADR 0016 section 5; their arrivals
  follow CORE 5.4, so the core order does not depend on Python dict order.
- **`max_commands`** is per agent and per decision delivery (ADR 0016
  section 5), unchanged by the agent count.

## 4. The options quoting agent: spaces

The spaces are defined in market-maker-rs (ADR 0011: no local copy) by
XM6-26 (released in market-maker-rs 0.10.0) and used by XM6-10a (the in
process mapping, `xynthex_rl::options`) and XM6-10b (the agent). This
section is what XM6-26 was asked to build.

### 4.1 The series window

An R-M3 based run lists about 40 strikes per expiry over several expiry
classes (ECON 3.9, `StrikeParams::default`), and series list, expire and
roll inside an episode: a library scenario spans two compressed days of
9 s with an expiry at 3 s into each day (DES-SCEN 2). A fixed instrument
list per episode cannot name them. So the instrument head indexes
**relative slots** (**new**):

- `E_w` expiry ranks: rank 0 is the nearest live option expiry at the
  decision, rank 1 the next, and so on, over all classes, ties by
  symbol.
- `K_w` strike ranks per expiry: the strikes of that expiry ordered by
  distance to the agent's last delivered index mark, ties to the lower
  strike; rank 0 is the nearest.
- Both rights. Slot `s = ((e * K_w) + k) * 2 + right`, with call 0 and
  put 1.
- One hedge lane: the perpetual, as the R-M2 gate profile hedges there
  (ADR 0016 section 12).

The profile declares `E_w` and `K_w`; the proposed values are `E_w = 2`,
`K_w = 5`, so 20 option slots plus the hedge lane. Each slot is resolved
at each decision from what the agent has been delivered: the listing in
its feed and the index mark (CORE 5.3, 5.5); never from core state. A
slot with no listed series (fewer live expiries or strikes) behaves as a
side with no observed touch (ADR 0016 section 12): nothing is sent and
the step info counts it. XM6-22 must deliver listings and delistings to
controlled agents; if it cannot, XM6-26 falls back to slots over the
series listed at `t_0` and alive to the end of the episode, with the
loss of the rank 0 expiry, and this section is amended.
**As built (XM6-22):** listings and settlements are delivered to every
controlled agent as reports at the marks latency after the listing or
settlement input, and returned with its next decision delivery, so the
fallback is not needed.

**As built (XM6-10a):** `options_gate_config` declares `E_w = 2`,
`K_w = 5`, the perpetual as the hedge lane, `step_ns = 1 s`, the R-M3
9 s day for `tau`, `sigma_delta = 0.5`, offsets of 1, 2, 5 and 10 ticks from
the observed mid, sizes of 1, 2, 5 and 10 lots and `max_orders = 4`; the
divisors are strike distance 100, time to expiry 20 000 ms, offsets 100
ticks, depth 100 lots, venue mark 1 000, position 100 lots, equity
100 (XM6-10d) and net delta 10, and the hedge lane's are those of the R-M2 gate
profile. `check_venue` refuses a hedge lane that is not a listed
perpetual and a day other than the venue calendar's.

**Public trades (XM6-17b0).** In a run with controlled agents, feed 0
follows every listed instrument from its listing to its delisting, and
each of its deliveries carries the public trades of its input
(instrument, price, lots, taker side; no order ids) to every controlled
agent, at that batch's market data latency. The trades of every followed
instrument arrive unfiltered: the consumer (the DES-BENCH 4.3 trade
flow) filters by series. The policy observation of section 4.2 ignores
them for now.

- **Ranking is exact.** Distances are `Decimal` differences of strike
  and the delivered index mark; expiry ranks compare integer instants.
  No `f32` or `f64` takes part in naming a slot.
- **No delivered index mark.** Before the agent's first index mark
  delivery every option slot is empty (nothing is sent for it and the
  step info counts it) and the net delta of 4.4 is undefined, so a hedge
  sends no `New` and is reported skipped; the hedge lane is idle.
- **A series that leaves the window.** At the first decision at which a
  series the agent has known orders on is in no slot, the mapping adds
  one `Cancel` per such order to that decision's commands, as remembered
  cancels are added (ADR 0016 section 5): within `max_commands`, under
  the drop rule, and a dropped one is retried at the next decision. So an
  agent keeps quotes it can no longer see by slot only until its cancels
  fit, at most a few decisions.
- **Expired but not delisted.** A slot may name a series whose expiry
  instant has passed in the core while the agent's feed has not yet
  delivered its delisting. Its commands are sent; the core rejects them
  with a taped `RejectReason` and the penalty of section 6 applies. This
  is intended: the slot follows the agent's delayed view, never core
  state (ADR 0008).

The account features (4.2) cover every series the agent holds or quotes,
so leaving the window hides nothing.

**As built (XM6-10b):** `xynthex_rl::options_env::OptionsEnv` runs one
or two controlled agents over an R-FULL lockstep run with these spaces:
each agent's `OptionsView` resolves the slots and maps a row of heads
(`OptionsView::map_heads`); a second `AccountView` over
`rfull_gate_profile` gives the hedge lane's M4-01 row and its feature
memory. `EquityChange` reads the collateral view of the agent's own
account as an account report at the marks latency: the last view
published before `t - marks_latency` (ADR 0016 section 4 as amended by
XM6-10b, coordinator decision). The environment is Rust only; XM6-10c
puts it behind the pool and Python. `max_commands` is
`gate_max_commands` (9), declared to the run, and the commands each
decision asks for (sent plus dropped) are recorded per episode, so a test
measures them against it (XM6-17d2).

### 4.2 Observation

`Space::Box` of `DType::F32`, each feature an exact `Decimal` or integer
divided by a profile divisor and clipped to `[-1, 1]` (ADR 0016 section
4). Per option slot, the 13 `SlotFeature`s of market-maker-rs 0.10.0
(`SlotFeature::ALL`), in order: `Present` (1 when the slot names a listed
series; an empty slot is all zeros), `StrikeDistance` (strike minus the
delivered index mark), `TimeToExpiry` (in milliseconds, negative once the
expiry has passed and the series is still listed in the view),
`HalfSpread` (half the observed spread, in ticks), `MarkOffset` (the
delivered venue mark minus the observed mid, in ticks), `BidSize` and
`AskSize` (the size at the best bid and ask, in lots), `VenueMark`,
`Position` (signed lots), `KnownBids`, `KnownAsks`, `PendingBids` and
`PendingAsks`. A feature with no value (one side missing, no mark) is
0 in the vector and absent from its exact part. Per hedge lane: the M4-01 features of
the R-M2 profile. Per agent, the 3 `AgentFeature`s in order:
`EquityChange` (since `b_0`, each equity from the agent's own collateral
view seen at the marks latency, ADR 0016 section 4), `NetDelta` (4.4) and `Decisions` (over
`max_steps`). The names, order and divisors (`OptionsScales`) are the
release's, with its published fixtures (`RL_OPTIONS_FIXTURES`; ADR 0016
section 10 item 3); XM6-26 uses them unchanged.

### 4.3 Action

`Space::MultiDiscrete` with heads, in order:

1. kind: the M4-01 kinds this environment maps (hold, quote, one-sided
   bid, one-sided ask, hedge, cancel; ADR 0016 section 12 "Kinds" still
   refuses the expiring quote and the cross hedge);
2. instrument: `2 * E_w * K_w + 1` values, the option slots then the
   hedge lane;
3. bid offset, ask offset: ticks from the observed mid, from the
   profile grid (ADR 0016 section 12);
4. size: lots from the profile grid.

One decision quotes one series: "per series quote". The mapping, the
known and pending rules, `max_commands = 2 * max_orders + 1` and the drop
rule are those of ADR 0016 sections 5 and 12, unchanged; `hedge` on an
option slot and a quote kind on the hedge lane are refused actions
(section 15), decided by the spec from the heads alone. The hedge reduces
the agent's net delta of 4.4 instead of the base position of section 12;
ADR 0016 section 17 amends section 12 for that in this MR.

### 4.4 Net delta

The net delta of an agent at a decision is a `Decimal` in base units:

- **Linear positions.** Every perpetual and future position of the agent,
  including the hedge lane: lots times the instrument's lot size,
  exact.
- **Options.** For each option series with a nonzero delivered position:
  lots times the contract's base units per lot times the Black Scholes
  delta with rate 0: `N(d1)` for a call and `N(d1) - 1` for a put, with
  `d1 = (ln(S / K) + sigma^2 * tau / 2) / (sigma * sqrt(tau))`.
- **Inputs.** `S` is the last delivered index mark; `K` the strike; `tau`
  the simulated time from the decision to the expiry instant divided by
  `365 * calendar.day` (ECON 3.7), so a compressed calendar compresses
  `tau` with its days; `sigma` is the profile constant `sigma_delta`
  (**new**), declared and fingerprinted in the `SpecId`. A constant
  volatility, not the implied volatility of the delivered option marks:
  inverting a mark needs an iterative solve whose result depends on its
  stopping rule, and the hedge needs only a stable sign and size.
- **At or past expiry** (`tau <= 0`, the series not yet settled in the
  view): delta 1 for a call with `S > K`, -1 for a put with `S < K`, else
  0.
- **Number boundary.** `S`, `K` and `tau` are converted from `Decimal` to
  `f64` once; `ln`, `sqrt` and `erfc` are `libm` (`N(x) = erfc(-x /
  sqrt(2)) / 2`), every other operation is IEEE basic with no FMA
  contraction, as CORE 8.4. Each series delta is rounded half to even to
  `10^-9` and converted back to `Decimal`; the products and the sum are
  exact. The function is market-maker-rs's (XM6-26), with fixtures checked
  on x86_64 and aarch64; `xynthex-rl` calls it and keeps no copy.
- **Hedge size.** `|net delta|` divided by the hedge lane's lot size and
  rounded toward zero gives the most lots the hedge may trade; the hedge
  sends the grid size capped by it, and nothing when it is 0 (ADR 0016
  section 17).
- **Validation.** The profile is refused when `sigma_delta <= 0`.

## 5. `step_ns` over the 18 s span

The library scenarios measure 18 s from `t_0` with no warm-up and stop
at `t_0 + 18 s` (DES-SCEN 2). ADR 0016 requires `step_ns` a whole number
of seconds (section 12), `think + L_max < step_ns` (section 3) and the
last decision `b_(max_steps)` before the stop.

- **`step_ns = 1 s`, `max_steps = 16`** (**new**). Decision `j` is at
  `b_j = t_0 + offset + (j + 1) s` (ADR 0016 section 3), the offset
  0.25 s on the R-FULL library rows (XM6-27), and `Env::new` requires
  `step_ns * (max_steps + 1) + offset < duration`, so the last decision
  is `b_16 = t_0 + 17.25 s`, before the stop at 18 s, and 16 is the
  largest value; every second has a collateral view and a premium
  sample (DES-SCEN 2). An expiry instant (3 s and 12 s) falls between two
  decisions (for 3 s, `b_1` at 2.25 s and `b_2` at 3.25 s), so the agent
  sees an expiry's settlement at the first decision after it, a quarter
  second later, and the expired series already cancelled by the venue.
- A larger step leaves too few decisions: 2 s gives 8, and the 2 s TWAP
  window and the expiry at 3 s are then seen once. A step under 1 s is
  refused by section 12.
- The options maker requotes at least every 5 s and funding is every
  3 s, both slower than the step.
- An episode is the whole scenario: no episode starts after `t_0`. Many
  episodes come from many seeds, through the seed rules of 16.3.

Validation stays where it is (ADR 0016 sections 3, 12): `new` refuses a
profile whose `think + L_max >= step_ns` or whose `b_(max_steps)` is not
before the scenario stop.

## 6. Reward per agent

- Each agent's reward is ADR 0016 section 6 over its own account: the
  change of its trading equity from `b_j` to `b_(j+1)`, minus the
  profile penalty times its taped rejections and refusals (section 15),
  as `f32` of `r / f32_unit`. No term reads another agent's account.
- **Trading equity** (amended by XM6-10d). The ECON 10.3 equity less
  the endowment's value at the spot lane's published mark: the
  definition of `account.trading_net`, the benchmark score. The sum of
  `r` over an episode is the change of the trading equity between the
  views read at `b_0` and at `b_N`, less the penalties: the score's
  change up to the last view at or before `b_N`, since what trades after
  that view and before the stop is in the score and in no reward. The
  reward does not pay the endowment's revaluation (millions on jump
  crash) that no quoting decision causes. `EquityChange` (section 4)
  reads the same equity; `OptionsScales.equity` is 100 and `f32_unit`
  is `OPTIONS_F32_UNIT`, 10 USDC (measured step rewards -43.32 to 0.62
  on the five rows). An account whose XYZ is no longer its endowment (a
  fill or a forced spot sale) ends the episode `Terminated` with that
  step's reward; the registry refuses that entry's score.
- **No team reward** (**new**). The agents compete in one venue; a shared
  reward would make the trained policy a cooperative one that no
  benchmark score measures.
- Options settle and exercise inside the episode. Equity at the
  published mark already includes the settlement cash at the settlement
  instant (ECON 10.3), so the reward needs no new term. XM6-23 delivers
  those events to the account view; the reward never waits for them,
  since it reads the outputs, not the view (section 6).
- `Terminated` on a `Default` ends every agent's episode with the reward
  up to that decision. "Every profile instrument has settled" (section 3)
  is not a termination under relative slots, since the window is never
  empty while the chain lists; truncation at `max_steps` ends the
  episode.
- The rewards are recomputed from the tape per agent and per step
  (XM6-10b, XM6-11), refusals included (ADR 0016 section 15).

## 7. The trainer (D4, N-PY1) and its training block

### 7.1 Choice

N-PY1 is Stable-Baselines3 `PPO` with an `MlpPolicy` over the `Box`
observation and the `MultiDiscrete` action of section 4. All controlled
agents share one policy: independent PPO with parameter sharing. SB3 is
trained on a `VecEnv` that `xynthex-rl-py` implements itself over the one
pool wrapper (coordinator decision); no third party conversion layer sits
on the training path. SB3 and its dependencies are released packages;
versions and wheel hashes are pinned in the lock of XM6-09a and recorded
in the training block.

Why: a maintained release with no code of ours that supports these
spaces natively; one shared policy makes `policy_hash` one value per
episode for every agent; an own `VecEnv` keeps the seed, hash and stop
rules below in the package that already owns the wrapper. Rejected: a
generic PettingZoo to `VecEnv` converter (it calls the parallel env's
unseeded reset and auto resets on its own, outside the seed set), RLlib
(a large runtime for two agents), CleanRL (scripts, not a release),
TorchRL MAPPO (a centralised critic needs a global state that a
controlled agent may not observe).

### 7.2 The training `VecEnv`

- **Entries.** `num_envs = instances * A`; entry `i * A + a` is slot `a`
  of pool instance `i`. One `step_async` and `step_wait` pair is one
  wrapper step of every instance.
- **Seeds and auto reset.** The pool has role `Training`, `AutoReset`
  `NextStep` (16.4) and seed `pool_seed`. The first `reset()` is the
  seeded reset of the pool with `pool_seed`, so instance `i`'s
  `episode_index` starts at 0; SB3's later `reset(seed=None)` calls never
  reseed. An instance whose episode ends is reset by the engine at its
  next step with the next `episode_index`, so every run seed is
  `keyed(pool_seed + i, (EPISODE, 0, episode_index))` with
  `episode_index < episodes_per_instance`: the declared set of 16.3,
  computed in advance.
- **The done step and the reset transition.** The step that ends an
  episode returns that episode's final observation, which is also its
  `terminal_observation` info. Under `NextStep` the following step of
  that instance is the reset: its action is ignored, and it returns the
  new episode's first observation with reward 0 and no done. That
  transition enters the PPO buffer; it is accepted, since it adds
  variance to the advantage estimates of one step per episode, not bias
  (its action has no effect on any outcome).
- **Initial policy hash.** Before `learn`, the trainer script calls
  `XynthexVecEnv.set_policy_hash(h)` with the hash of the freshly
  initialised parameters (ADR 0016 section 7), which writes `h` for every
  controlled agent on the board of 16.5; `reset()` refuses until it has
  been called. A callback's `_on_rollout_start` calls the same method
  with the hash of the current parameters; it only refreshes the board,
  since SB3 changes the parameters only between rollouts. An episode that
  spans a policy update carries the hash it started with, as section 7
  defines.
- **Budget and stop.** Each instance counts the episodes it has started.
  When a step ends an episode of an instance that has started
  `episodes_per_instance`, the `VecEnv` marks the run exhausted, and the
  callback's `_on_step` returns `False`, so SB3 stops before the next
  step, the one that would reset. The episodes still running on the other
  instances are then ended by `close()`: `end` with `Abandoned`
  (DES-LOCK 6), which seals each run; they are not aborts (16.2) and are
  reported apart from the episodes that ended normally. No reset follows
  the stop, so no seed outside the declared set is used.
  SB3 adds `num_envs` to its timestep count per step, and each episode
  costs at most `max_steps` steps plus its `NextStep` reset step, so the
  run takes at most `instances * A * episodes_per_instance *
  (max_steps + 1)` timesteps; `total_timesteps` is set above that bound,
  so the episode budget is what stops the run.
- **Aborted episodes.** An episode aborted by `HostOut::abort` (16.2) is
  shown to SB3 as a done step of every entry of that instance, with the
  abort code of 16.2 in each entry's info; it counts toward the budget
  and is reported apart, as 16.2 asks.
- **Episodes shortened by `Default`.** An episode that terminates early
  counts as one episode of the budget, like a full one; the budget counts
  episodes, never steps, so a run with many defaults trains on fewer
  steps and reports it.
- **Time limits.** SB3 merges `terminated` and `truncated` into one done.
  It bootstraps a truncated step only when the info holds
  `TimeLimit.truncated` together with `terminal_observation`; our
  `VecEnv` never sets `TimeLimit.truncated`, so no step is bootstrapped.
  This is accepted: the
  observation carries the decision count over `max_steps` (4.2), so the
  end of an episode is a function of the observation and the value
  target stays consistent.
- **Threads and seeds.** `torch.set_num_threads(1)`, and the SB3 and
  torch seeds derived from `pool_seed` by a declared rule. This makes a
  rerun on one machine closer to repeatable and proves nothing across
  machines: the evidence is replay only (D4).

### 7.3 Evaluation

The trained and control policies are evaluated through the `ParallelEnv`
of 2.2 directly, not the `VecEnv`: a pool of the evaluation role,
`AutoReset::Disabled`, rule `host-direct`, one `reset(seed=s)` per seed
`s` of `E` or `E'`, with the policy hash set before each reset. Actions
are sampled from the policy, one draw per head from its categorical
distribution, with a `torch.Generator` of its own seeded by `s` (not the
global generator); so on one machine an evaluation episode depends only
on the policy parameters and the seed; across machines only the replay
of its tape is evidence. Trainer `sb3-ppo-shared/2` (XM6-11): `/1`
evaluated the argmax per head, under which a near uniform initial
policy plays one fixed action; on two rows that action never filled, the
control scored 0 on every seed and `nu` was 0, and a trained policy
that learned to hold scored 0 as well. Every
controlled agent of an evaluation runs the same policy.

### 7.4 The training block

Every field of ADR 0016 section 7 and 14, with the 16.3 fields
(`pool_seed`, `instances`, `episodes_per_instance`, rule
`xynthex-rl/2 host-episode-seed`), plus (**new**, added to DES-REG by
XM6-24):

| Field | Content |
|---|---|
| trainer | `sb3-ppo-shared/2`, the id of section 7.1 (`/2`: the sampled evaluation of 7.3, XM6-11) |
| packages | name, version and wheel hash of `stable-baselines3`, `pettingzoo`, `gymnasium` and `torch` from the lock, and `xynthex-rl-py` with the version, commit and wheel SHA-256 that `make python-check` prints for the recording checkout (it is never in the lock, XM6-09a) |
| PPO parameters | `n_envs = instances * A` (derived), `learning_rate`, `n_steps`, `batch_size`, `n_epochs`, `gamma`, `gae_lambda`, `clip_range`, `ent_coef`, `vf_coef`, `max_grad_norm`, `net_arch` |
| controlled agents | `A`, and the account of each slot |
| profile | the options profile of section 4 with `E_w`, `K_w`, `sigma_delta`, `step_ns`, `max_steps = 16`, and the reward's `penalty` and `f32_unit`, which its `SpecId` does not fingerprint (XM6-10c) |
| scoring | `sum(account.net)` over the slot accounts, and the accounts (DES-BENCH 3) |
| ADR 0006 mode | the fundamental mode and the feedback flag of the run (plan D6) |

Validation before the first episode, naming the field, as section 14
does: a missing field, an unknown trainer id, a package not in the lock
(`xynthex-rl-py` excepted: it is built from the recording checkout),
a PPO parameter out of range (not positive, or `batch_size` not dividing
`n_steps * instances * A`), a profile without `Hold` (16.2), an `A`
without a registered id (16.1), `SameStep`, a role other than `Training`,
`max_steps` above the bound of section 5, and `reset` before
`set_policy_hash`.

### 7.5 As built (XM6-11)

- **The script.** `python -m xynthex_rl_py.train <spec.json> <work-dir>`
  (`crates/xynthex-rl-py/python/xynthex_rl_py/train.py`): Stable-Baselines3
  `PPO` from the lock, one `MlpPolicy` shared by the two slots, over the
  `XynthexVecEnv` of 7.2 on the options environment of a library row.
  The SB3 and torch seed is `pool_seed`; `torch.set_num_threads(1)`.
- **The block before the first episode.** The script adds the package
  records to the declared spec (`crates/xynthex-rl-py/specs/`, one per
  benchmark row and the feedback run) and calls `xynthex train block`,
  which builds the format 2 block of 7.4 and validates it as
  `docs/design/registry.md` 12.1 does; its `training_ref` goes into every
  manifest. The four runtime packages and their wheel SHA-256 come from
  the `pip install --report` of the lock that `PY_FULL=1 make
  python-check` writes; `xynthex-rl-py` from that run's wheel record,
  version `<version>+<commit>`, refused when the checkout is dirty.
- **Evaluation.** `Control` and `NoiseFloor` run the initial parameters,
  `Trained` the final ones, as 7.3.
- **Registration.** `xynthex train record` adds every sealed run under
  `<work-dir>/runs` (training episodes stored), writes
  `training-input-2.xm` and runs `add-training`. `result.json` keeps the
  wall time, the host and a per rollout reward log, outside every hash.
- **No evidence floor.** The six specs declare `n_act 0` and `n_fill 0`:
  the evidence condition of the X-M5 plan 6.1 is empty in these runs.
  `add-training` checks both floors on every slot account of every
  episode, and a slot that never fills is a valid outcome (DES-BENCH 3
  scores it 0), as is a policy that learns to hold; a floor above 0
  would refuse the whole record after the single attempt.

## 8. What other slices take from here

- **XM6-05 (DES-BENCH):** `step_ns = 1 s` and `max_steps = 16` (section 5)
  for every benchmark scenario, and the cadence the in-process baseline
  must share; one account per controlled agent (section 3); the number
  `A` of controlled agents in the evaluation runs; the budget semantics
  of 7.2 (episodes, not steps; episodes cut at the stop reported apart);
  the scoring account of 7.4.
- **XM6-07:** the wrapper of 16.5 stays the only entry; role `None` of
  ADR 0016 section 17.
- **XM6-09a:** the package and its pool wrapper (`Pool`), the hash
  pinned lock with the packages of 7.4, the gate (ADR 0016 16.9); the
  wheel is built from the checkout, never taken from the lock.
- **XM6-09b:** 2.2, 2.3 and the `VecEnv` of 7.2 (coordinator decision),
  with the tests of section 9 items 1 to 3.
- **XM6-10a:** the in process mapping of section 4 on the XM6-26 release
  (market-maker-rs 0.10.0), with the hedge of ADR 0016 section 17.
- **XM6-10b:** the agent over that mapping, with the spaces of section 4.
- **XM6-10c:** the options environment behind the pool: ids
  `xynthex/Options1-v1` and `xynthex/Options2-v1`, the selector of 2.1
  (ADR 0016 section 19).
- **XM6-11:** sections 6 and 7.
- **XM6-22:** the schedule rule of section 1, one account per controlled
  agent, listings delivered to controlled agents (4.1); every run with a
  controlled agent has tier `External`.
- **XM6-23:** termination only by `Default` or truncation (ADR 0016
  section 17); settlement and exercise of the options inside the episode
  delivered to the account view, their cash entering the reward (plan
  row amended).
- **XM6-24:** the training block fields of 7.4 (plan row amended).
- **XM6-26:** section 4: the spaces, the profile constants the `SpecId`
  fingerprints (`E_w`, `K_w`, `sigma_delta`, grids, divisors), and the
  net delta of 4.4, with cross architecture fixtures (plan row amended).

## 9. Tests

1. PettingZoo `parallel_api_test` passes on `xynthex/Lockstep2-v1`,
   `xynthex/Lockstep1-v1`, `xynthex/Options2-v1` and
   `xynthex/Options1-v1`;
2. Gymnasium `check_env` passes on the single-agent view; the view
   refuses `A = 2`;
3. a refused joint action from Python returns normally, the refused
   agent's info says so, and the refusals block holds the pair;
4. the same action rows from Python and from Rust give the same input
   and output hashes (XM6-09a on `parity.json`; XM6-10c on the options
   ids, `options_parity.json`);
5. slot resolution: a fixture of delivered listings and marks gives the
   expected slot to series map, including an empty slot and a slot whose
   series expires between two decisions;
6. a training block missing any field of 7.4, or with a package version
   not in the lock (`xynthex-rl-py` excepted: its version, commit and
   wheel SHA-256 are those `make python-check` prints for the recording
   checkout), is refused before any episode;
7. two agents, one shared policy: every episode's manifest carries the
   same `policy_hash` for both slots, equal to the hash computed from the
   parameters at that rollout's start, and the first episodes carry the
   hash set before `learn`;
8. the training `VecEnv` stops at the episode budget: no reset after the
   stop, every run seed in the declared set, cut episodes sealed
   `Abandoned` and reported apart;
9. net delta fixtures from XM6-26 give equal `Decimal` deltas on x86_64
   and aarch64; a series leaving the window is cancelled within
   `max_commands`;
10. the evaluation sampler: the same seed draws the same actions
    whatever the global generator; another seed draws others.

## 10. Alternatives considered

- **PettingZoo AEC.** Rejected by D3: a lockstep batch decides all
  controlled agents at one `t`; AEC would serialise them and suggest an
  order the core does not have.
- **A quote head per slot** (one decision quotes every series).
  Rejected for X-M6: `max_commands` grows with the window (up to
  `2 * 2 * E_w * K_w` plus the hedge) and passes the per agent rate limit
  ADR 0016 section 5 validates against; the action space grows to 40
  offset heads. It stays open for a later milestone.
- **Fixed instrument lists per episode.** Rejected: series expire and roll
  within the 18 s span (4.1).
- **One policy per agent.** Possible with the same block (a list of
  policy hashes), but it doubles the parameters to train inside one time
  box for no claim the gate makes.
