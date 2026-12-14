# ADR 0016: the RL environment

Status: accepted (2026-11-14, by the coordinator and the reviewer; D3 by
the owner).
Closes X-M5 plan decisions D3 to D8 (slice XM5-02, ADR-ENV).

Amended 2026-11-18 by XM6-01 (X-M6 plan D1, D4b): section 16 binds
`xynthex-rl` to tessera-rl 0.3 and its host API. It replaced section 2
(option (b) restricted) when XM6-07 merged (16.8).

**Owner decision (2026-11-14).** D3 restricted (b) is accepted:
`xynthex-rl` uses only the plain types of `tessera-rl-core` (`Space`,
`DType`, `BoxBounds`, `AgentSlot`, `EpisodeEnd`) and no tessera-rl
`Environment`, and this meets "tessera-rl environment" of
`docs/plan/vision.md` (sections 3 and 5). If Xynthex needs anything
else from tessera-rl, an issue may be opened on tessera-rl. A gate that
needs Python stays an owner decision.

Sources: the X-M5 plan (`docs/plan/x-m5.md`), CORE, ECON, INV-TR, the
crosswalk, ADRs 0008, 0010 and 0011. MMRS is the local checkout of
market-maker-rs at `0c0cc07` (0.7.1); TRL is the one of tessera-rl at
`2338bab` (branch `feat/m2-py-evaluator`, workspace version 0.1.0). A
choice this ADR makes is marked **new**.

**Lockstep.** XM5-01 is written: `docs/design/lockstep.md` (DES-LOCK)
fixes D1 (a), actions enter through the CORE 5.4 path, and D2 (a), each
episode is one run with its own seed and tape. This ADR uses its step
protocol, its decision deliveries and its `max_commands`.

## Decision

### 1. Place in the architecture

- The environment is the crate `xynthex-rl` (plan section 2). It is
  outside the core set and the core fingerprint, and the manifest
  records it as an agent crate (CORE 10.2).
- It is a lockstep controller: the controlled agents and the run have
  tier `External` (CORE 5.6). It never runs during replay (CORE 10.3
  step 5). Admission stays the core's (ADR 0008).
- **New:** it follows the bans of `xynthex-metrics` (plan section 2):
  exact `Decimal`, no `std` transcendental, no `HashMap`.

### 2. Binding to tessera-rl (D3): option (b), restricted

Feasibility check against TRL and the published crate:

- A full `Environment` is not possible over the core. `EnvState` is
  `Canonical + StateInit + Copy + 'static`, and `reset`, `step` and
  `observe` are associated functions without `&self`
  (`crates/tessera-rl-core/src/env.rs:22`, `:106`, `:109`, `:120`). The
  core holds heap books (CORE 8.1).
- Usable without that trait: `Space`, `DType` and `BoxBounds`
  (`space/definition.rs:18`, `space/mod.rs:12`), `AgentSlot`
  (`agent.rs:11`) and `EpisodeEnd` (`step_out.rs:11`), all plain public
  types of `tessera-rl-core`, whose dependencies are `tessera-rl-num`,
  `thiserror` and `xxhash-rust` (`crates/tessera-rl-core/Cargo.toml`).
- Not usable as a supported API: the views `Actions`, `StepOut`,
  `ObsWriter` and `MaskWriter`. Their constructors are `pub` but
  `#[doc(hidden)]` and documented "Engine-only" (`io.rs:26`, `:110`,
  `:145`; `step_out.rs:52`). The engine code that turns a `Space` into
  heads is private (`crates/tessera-rl-engine/src/lib.rs:18`).
- Published: `tessera-rl-core` 0.2.0 is on crates.io (2026-11-14; 0.1.0 on
  2026-11-04), breaking against 0.1 elsewhere. The five types above are byte
  identical to 0.1.0. 0.2.0 adds the dependency `inventory` 0.3 and moves
  `tessera-rl-num` to 0.2.0, beside `thiserror` and `xxhash-rust` (crates.io
  dependency list, checked read-only). INV-TR 2 (only `0.0.1`) is out of date.

Decision. `xynthex-rl` depends on `tessera-rl-core` 0.2 and uses only
`Space`, `DType`, `BoxBounds`, `AgentSlot` and `EpisodeEnd`. Its action
rows and step outputs are its own types (**new**), with the layout the
views read: per agent, discrete heads as `i32` and rewards as `f32`
(`io.rs:17`, `step_out.rs:35`). It calls no hidden constructor and uses
no `EnvPool`, snapshot, fork, `StepRng` or tessera `Tier`, which has no
`External` (`agent.rs:38`). Randomness is CORE 6 only. Missing for
more: supported view constructors or a host-driven environment
interface. That request is N-TR3 (**new**); the owner allows an issue
on tessera-rl for it, or for anything else Xynthex needs, when a slice
needs it. The gate does not.

### 3. Step contract seen by a trainer

- **Episode.** One run in clock mode `Lockstep` (D2 a). It starts at the
  scenario start `t_0` and has at most `max_steps` actions.
- **Episode seed (new).** Training episode `k` has run seed
  `keyed(training_seed, (EPISODE, 0, k))`: the stream seed function of
  CORE 6.1, called by `xynthex-rl` with a constant `EPISODE` of its own.
  The result is an ordinary run seed. CORE 6.2 is not edited and the
  core fingerprint does not move. `E` and `E'` are explicit seed lists.
  The harness refuses a block in which the training seeds, `E` and `E'`
  are not pairwise disjoint.
- **Decisions.** A controlled agent's deliveries are decision
  deliveries, those of its decision schedule, or other deliveries,
  which the shim records: a feed message updates the replica and a
  report is kept for the next decision delivery (DES-LOCK 1). A step is
  one decision, and the decision count is the number of decisions the
  agent appears in (DES-LOCK 1). A decision at `t` holds only the
  controlled agents with at least one decision delivery at `t`
  (DES-LOCK 2); an agent with only other deliveries at `t` is not in
  it.
- **Decision instants (new).** In the gate profile the decision
  schedule is one recurring timer (CORE 4.2) and nothing else, so each
  decision has exactly one decision delivery: decision `j`, from 0, is
  at `b_j = t_0 + offset + (j + 1) * step_ns`, where `offset` is the
  host's decision offset (0 on R-M2; 0.25 s on the R-FULL library rows,
  XM6-27, so a decision never sits on a mark instant). A step lasts
  exactly `step_ns` of simulated time. The agent's inbound latency model declares a maximum
  `L_max`, which bounds every draw. Validation requires
  `think + L_max < step_ns`, so every command arrives before the next
  decision (DES-LOCK 4.2). It also requires the scenario stop to be
  after `b_(max_steps)`, the last decision of a full episode, so that
  decision always exists.
- **`reset(seed)`** is `start` followed by `run_until_decision`
  (DES-LOCK 2): it builds a fresh run from the scenario, the profile and
  the seed and returns the observations of the decision deliveries at
  `b_0`.
- **`step(actions)`** is `submit` followed by `run_until_decision`. It
  maps each agent's action to commands for its decision delivery
  (section 5), given per delivery index as DES-LOCK 2 requires; they
  arrive at `b_j + max(think + L, 1 ns)` (CORE 5.4, DES-LOCK 4). It
  returns, per agent of the next decision, the observation of its
  decision delivery at `b_(j+1)`, the reward of section 6 and the two
  flags.
- **Truncation:** `max_steps` actions were taken, as M4-01 truncates
  (MMRS `src/rl/spec.rs:776`). The agent appears in `max_steps + 1`
  decisions: the one of `reset` and one after each action. The last,
  at `b_(max_steps)`, gives the final observation and reward; its
  action is never asked for, since `end` closes it while it is still
  `Pending` (DES-LOCK 6), and its decision delivery has no commands.
  Each controlled agent therefore has `max_steps + 1` decisions per
  episode (`docs/design/lockstep.md:363`): `max_steps` submitted and
  one ended in `Pending`. **Termination
  (new):** the controlled account is in `Default` (ECON 11.1), or
  every profile instrument has settled (the second condition is removed
  for profiles with relative series slots, section 17). In the options
  environment (XM6-10d) a controlled account whose XYZ is no longer its
  endowment (section 6) also terminates. Both are computed like the
  reward, from outputs before the decision, and reported as
  `EpisodeEnd`. After either, the environment calls `end` with the
  reason, which stops and seals the run (DES-LOCK 6).
- **Finished (new).** Once the result of `reset` or `step` carries
  truncation or termination, the environment is `Finished`; the name
  avoids the driver's `Step::Ended`. That result still
  holds the observation and the reward up to the decision that ended
  it; a `reset` that ends at once (the account starts in `Default`)
  gives the flag and no reward. In `Finished`, `step` returns a typed
  error and changes nothing, no reward is computed for a `b_(j+1)`
  that does not exist, and only `reset` starts a new episode. A fatal
  output or a class 4 abort is not an episode end: `reset` or `step`
  returns a typed error.

### 4. Observation

- **As of the delivery.** The observation of a decision delivery is
  the state as of that delivery, not the end of its instant (DES-LOCK
  3): its event, its feed snapshot and the reports recorded since the
  agent's previous decision delivery. A class 4 event dispatched later
  in the same instant enters the next observation.
- **Inputs.** Only what CORE 5.3 and 5.5 deliver to the agent: the feed snapshot
  of the delivery (`Feed::top`, `Feed::level`,
  `crates/xynthex-driver/src/feed.rs`), never the live replica `run.feed`; the
  reference prices delivered to it, which reach it only as mark deliveries
  (`crates/xynthex-scenarios/src/rm2.rs:1337`); its own account reports with
  outbound latency, as recorded reports; its own decision count and the profile
  constants. Account reports are the execution reports and every other event
  that changes the account: funding, settlement, exercise, and the
  `AdlClose` of ADR 0014 (amended by XM6-23: no `InsuranceDraw` report,
  since the draw covers the deficit of an account already in `Default`,
  which ends its episode, and the reward reads the collateral views). All
  reach the agent as delayed
  class 4 deliveries (CORE 5.1, 5.5). The account part is built by `xynthex-rl`
  from them alone, as the `AccountView` of CORE 5.1; `AgentApi` has only `now`
  and `submit` today (`crates/xynthex-driver/src/agent.rs:154`). The observation
  never reads the ledger or any core state. A controlled agent with `DirectView`
  is refused in the gate (**new**).
  **Amended by XM6-10b (coordinator decision):** the collateral view of the
  agent's own account (ECON 10.3) is an account report at the marks latency:
  the options environment reads it from the run's outputs with that delay,
  strictly (the last view published before `t - marks_latency`), for the
  `EquityChange` feature of DES-MARL 4.2, and the spot lane's mark
  published before that view (XM6-10d, section 6). No other account's view and no
  later view is read; the host delivers nothing new, so no hash changes.
- **Profile (D6 b).** A declared block: the ordered instrument subset
  with the role of each (quoted or hedge), the depth, `step_ns`,
  `max_steps`, `max_orders` (section 5), the offset and size grids, the
  normalisation divisors, `f32_unit`, the penalty and the terminal
  valuation. It is added in market-maker-rs by XM5-02b under
  market-maker-rs#326 (section 10), never as a local copy (ADR 0011).
- **Numbers.** Each feature is first an exact `Decimal` or integer, then
  divided by a profile constant, clipped to `[-1, 1]` and converted to
  `f32`, as M4-01 does (MMRS `src/rl/mod.rs`, `src/rl/features.rs:24`).
  The space is `Space::Box` of `DType::F32`.
- **Rule (new).** `xynthex-rl` never reads an `f32` back. The action
  space is discrete only, so no `f32` reaches the core at all. A
  continuous head needs an amendment that fixes its quantisation.

### 5. Action

- **Space.** `Space::MultiDiscrete` per agent. The heads encode the
  M4-01 action (`RlAction`: hold, quote, one-sided, hedge, cancel; MMRS
  `src/rl/env.rs:138`) and, **new**, the index of the instrument in the
  profile subset. The exact head layout is fixed by XM5-14 against the
  M4-01 release of section 10.
- **Mapping.** Integers only: offsets in ticks from the observed mid
  (amended by XM5-14, section 12) and sizes in lots from the grids give `price_ticks` and `qty_lots`
  (CORE 5.2). The agent's orders on a side of an instrument are
  *known* (accepted, with an `OrderId`, from its recorded reports) or
  *pending* (a `New` submitted whose `Accepted` report has not arrived).
  Quote: per side, a known resting order becomes
  `AgentCommand::Replace`; with none, a `New` with a limit kind, unless
  the side already has a pending `New`, in which case nothing is sent.
  One-sided: as quote on its side, and it cancels every known order of
  the other side, as M4-01 does (MMRS `src/rl/env.rs:152`). Hedge: one
  `Cancel` per known resting order on the hedge instrument, then one
  `New` there, as M4-01 replaces resting orders; the `New` is not sent
  when its side holds `max_orders` known or pending orders or already
  has a pending `New`, and the step info reports the skipped hedge.
  Cancel: one `Cancel` per known order of the action's instrument.
  Hold sends nothing (`agent.rs:38`). A pending order cannot be
  cancelled without an `OrderId`: its cancel is remembered and issued
  at the agent's first decision after its `Accepted` report arrives
  (**new**). A remembered cancel stays remembered until issued, even
  when the drop rule below drops it; a later quote on that side voids
  it. So quote, cancel while the `New` is pending, then quote again
  leaves the order resting, and no cancel is sent. Commands are submitted
  in profile instrument order, cancels first, then bid before ask
  (**new**).
- **Illegal actions.** Outside the declared space (a wrong head count
  or index): `step` returns a typed error, nothing is submitted and the
  state does not change, as `InvalidActionPolicy::Mask` (MMRS
  `src/rl/mod.rs`). Inside the space but refused by the venue: the
  command is submitted as it is, the core rejects it with a taped
  `RejectReason` (`crates/xynthex-core/src/outputs.rs:34`), and the
  agent receives the reject as a report. A mask is advisory, built from
  the agent's delayed view, and never filters a command (ADR 0008).
- **`max_commands` (new).** The run limit of DES-LOCK 4.1, the most
  commands one agent may submit for one decision delivery, declared in
  the manifest. By construction known plus pending orders stay at most
  `max_orders` per side: a quote or a hedge never adds a `New` beside
  a pending one or to a side at `max_orders`, and the profile
  validates `max_orders >= 1`. Per
  action, with `k <= max_orders` known orders per side: hold sends 0;
  quote at most 2 (one `Replace` or `New` per side); one-sided at most
  `max_orders + 1` (the cancels of the other side, then one command on
  its own side); cancel at most `2 * max_orders`; hedge at most
  `2 * max_orders + 1` (a `Cancel` per known order on both sides of
  the hedge instrument, then one `New`). The largest is the hedge,
  so `max_commands = 2 * max_orders + 1`, and validation refuses a
  profile without `max_orders`. Remembered cancels are added to the
  action of the decision that issues them. If the commands of a
  decision would still exceed `max_commands`, the mapping
  drops the lowest priority commands deterministically: new orders
  before replaces before cancels, and within a class the last in
  submission order first. `step` then returns normally, with the count
  of dropped commands in the step info; a dropped remembered cancel
  stays remembered for the next decision. `submit` never refuses an
  action inside the space; `TooManyCommands` (DES-LOCK 7) can only come
  from a mapping bug, and a test checks it never occurs.
- **Rate limits.** Only the core's per agent `RateLimit`
  (`crates/xynthex-core/src/risk.rs:43`), taped as `RateLimited`.
  **New:** validation refuses a profile whose largest command count
  per step exceeds that limit.

### 6. Reward

- For step `j` and agent `a`: `r = Eq_a(b_(j+1)) - Eq_a(b_j) - penalty`.
  `Eq_a(b)` is the equity of ECON 10.3 for the agent's account, from
  the journal and the published marks and index in the outputs of every
  input dispatched before the class 4 events of instant `b`.
- It follows the venue clock, not the agent's latency, and is not an
  observation, as in M4-01 (`policy_input`, MMRS `src/rl/spec.rs:751`).
- `penalty` is the profile penalty times the taped rejections of the
  agent's commands in the window, `RateLimited` included (**new**).
  The gate profile sets 0.
- Everything is exact `Decimal`. The `f32` is `r / f32_unit`, converted
  once at the boundary. With no penalty, the sum of `r` over an episode
  is exactly the change of equity.
- `xynthex-rl` computes it with one pure function of its own over the
  ledger equity (`docs/design/metrics.md`, ECON 10.3), outside the
  dispatch loop; test 3 of section 9 runs it on a replay. It values
  the ledger equity at the published mark, which is the venue mark
  reward variant that market-maker-rs#326 (item 3) asks the spec to
  declare, so the `SpecId` fingerprints the reward Xynthex computes.
- **Amended by XM6-10d: the options environment rewards the trading
  result.** There `Eq_a(b)` is the trading equity: the ECON 10.3 equity
  of the view less the value of the account's endowment `q_0` (its XYZ
  at the first view) at the spot lane's published mark before that view,
  valued as the ledger values XYZ (`q_0 * base_quantum * mark`, half to
  even to the cash quantum). That mark is the index the view values XYZ
  at (mark decimals not below index decimals, a spot mark at every
  collateral step: both hold on R-M2 and R-FULL), so the endowment's
  revaluation cancels exactly. The sum of `r` over an episode is the
  change of the trading equity between the views read at `b_0` and at
  `b_N`, less the penalties. It is the change of `account.trading_net`
  (`xynthex-registry` `training_ops2.rs`) up to the last view at or
  before `b_N`: what trades after that view and before the stop (the
  decision offset, 250 ms on the library rows) is in the score and in no
  reward. A view whose XYZ is not `q_0` (a fill or a forced spot sale on
  the endowment's lane, where that score is undefined) is still valued,
  and ends the episode `Terminated` (section 3) with that step's reward;
  the registry keeps refusing the score of such an entry. The outputs
  the reward keeps (`reward_output`) add the spot lane's published mark.
  `EquityChange` (section 4) reads the same equity. `OptionsScales.equity`
  is 100 and the options `f32_unit` is `options_env::OPTIONS_F32_UNIT`
  (10 USDC), on the scale of the trading result, not of the endowment's
  revaluation; it is not the hedge profile's, no `SpecId` fingerprints
  it, and the training block records it (XM6-10c). The M4-01
  environments keep the equity of the first item.

### 7. Multi-agent (D7) and the training block (D8)

- **API.** `n >= 1` controlled agents, declared in the manifest. Slot
  `i` is the `i`-th controlled `AgentId` in ascending order
  (`AgentSlot`). A batch holds every controlled agent with a decision
  delivery at that `t` (DES-LOCK 2, CORE 4.2); `submit` takes exactly
  that set. An agent's
  reward accumulates between its own decisions. The gate run has one
  controlled agent (D7 a); ADR 0011 holds through the API and test 7,
  which XM5-14b carries (section 9).
- **Training block: declared fields.** Fixed before the run, hashed
  into `training_ref` (DES-REG) and validated before any episode runs:
  every field of plan section 6.1 (the training scenario;
  `training_seed` and the rule of section 3; `E` and `E'` with
  `|E'| = |E|`; the baseline and its parameters; the score, a metric
  id of DES-METRICS, and its direction; `m_learn`; `n_train`, `n_act`,
  `n_fill`, `n_eval`) and the **new** fields: the training target, the
  profile, the M4-01 `SpecId`, and the trainer with its version and
  parameters.
- **Recorded outputs.** `policy_before` and `policy_after` are outputs
  of the training. They are in the training record only, never in the
  declared block (DES-REG training record).
- **Policy hash (new).** The parameters in their declared order, each
  as `f32` little endian, concatenated; the hash is BLAKE3 of the
  domain tag "xynthex-rl/1 policy" as an `xenc` string followed by
  those bytes. Parameters are not bit equal across machines (section
  8), so the hash identifies the recorded parameters, not a
  recomputation. The learner emits the policy hash at the start of
  every training episode, and the episode's manifest carries it
  (DES-REG, role `Training`).
- **Criterion (D8 a).** As plan section 6.1: `nu`, then
  `delta_learn = m_learn * nu`, and the trained policy beats the control
  on `E` in the declared direction by at least `delta_learn`. The
  baseline is reported, not gated. The minimum `n_eval` is 10 (**new**).
- **Computing `nu` (new).** No square root, no division and no
  `Decimal` product, since `rust_decimal` can round a product past 28
  digits. Each score is rounded half to even to 6 decimals (plan
  section 6.1) and scaled by `10^6` to an integer. `m_learn` is declared
  with at most 2 decimals; `M = 100 * m_learn`. Everything below is
  checked `i128`, and an overflow fails the gate. With `n = |E|`, which
  must be at least 2 for the standard error (the minimum is 10): sums
  `S` (control on `E`), `S'` (control on `E'`) and `T` (trained on `E`),
  `Q` the control's sum of squared scores on `E`, and
  `V = n * Q - S * S`. The squared standard error is
  `V / (n * n * (n - 1))`, from the sample variance. The criterion
  holds when `d = T - S`, negated if lower is better, satisfies
  `d > 0`, `100 * d >= M * |S - S'|` and
  `10^4 * d * d * (n - 1) >= M * M * V`. `nu > 0` means `S != S'` or
  `V > 0`. The reported `nu` is rounded and never compared. With
  `nu = 0` (`S = S'` and `V = 0`) the criterion does not hold: the
  record is a negative result with `passed` false, not a refusal
  (amended by XM6-11).

### 8. Python (D4), trainer (D5), determinism

- **D4 (a).** The gate is Rust only. TRL `tessera_rl.make` knows three
  hard-coded ids (`python/tessera_rl/_env.py:255`). The `register!`
  macro exists in 0.2.0 (`src/envs/register.rs`) but needs `Persist`,
  so an `Environment`, which section 2 excludes; D4 (a) holds.
- **D5 (c).** market-maker-rs#100 is `mm-rl-bridge` in `bridges/python`, with
  `publish = false`: a Python bridge to stable-baselines3 over the
  market-maker-rs kernel (MMRS `CHANGELOG.md` 0.7.0), neither released nor Rust.
  The gate uses a small test-only learner in `xynthex-rl`. It sees only the
  environment of this ADR: the spaces of the `RlSpec` built from the profile,
  the observations that `xynthex-rl` computes with the public functions of the
  XM5-02b release (section 10), and the rewards of section 6, which are
  `xynthex-rl`'s own; it needs nothing else from market-maker-rs. One thread, no
  wall clock, exploration from a CORE 6 stream keyed by the training seed
  (**new**). It uses IEEE basic operations only: no FMA contraction, and `libm`
  for every transcendental (**new**). XM5-16 picks the algorithm.
- **Gate evidence (new).** The training run happens once, on one target
  declared in the training block, and the verdict is computed from its
  recorded tapes. On both architectures the evidence is the replay of
  those tapes and the recomputed `Decimal` scores, not a re-training,
  which may give other parameters, tapes and verdict.
- **Guaranteed.** Every recorded episode replays under AFAP to its
  `output_hash` on both reference targets (CORE 11 item 1). Rewards,
  flags and scores recomputed from a replay are equal in `Decimal`. The
  same action sequence gives the same hashes, under D1 (a).
- **Not guaranteed.** Re-simulation of a lockstep run, which the CLI
  refuses (CORE 11 item 2). Bit equality of `f32` values or policy
  parameters across machines: the gate compares only `Decimal` scores.

### 9. Tests

XM5-14 carries tests 1, 2, 3, 6 and 8; test 4 without the rate limit
case; and the first clause of test 5. XM5-14b carries test 7, the
rate limit case of test 4 (R-M2 declares no rate limit), and the
`DirectView` and funding clauses of test 5 (amended by XM5-14,
section 12).

1. the spaces equal the M4-01 specification for the profile: `SpecId`
   checked with `RlSpec::ensure` before any step;
2. a random policy episode replays to its output hash on both targets;
3. per step, the reward and flags recomputed from the replayed outputs
   equal those given to the trainer, in `Decimal`;
4. each illegal action class: a typed error with unchanged hashes, and
   a taped rejection for a venue refusal and for a rate limit;
5. an observation does not change when undelivered core state changes;
   a funding payment enters the account view only at its delayed
   delivery; `DirectView` is refused;
6. a scripted policy run twice gives equal input and output hashes;
7. two controlled agents: batches, slots and per agent rewards;
8. the action mapping: the drop rule never fires in the gate profile,
   a forced case reports the dropped count, the pending rule sends no
   second `New`, and remembered cancels are issued, kept when dropped
   and voided by a later quote.

XM5-16 carries: block validation (a missing or out of range value is
refused before any episode); the seed rule and disjointness; each
evidence condition of plan section 6.1 with a failing case; the three
evaluations and the noise floor, from tapes in the registry.

## Alternatives considered

- **D3 (a), a full `Environment`.** Rejected: it rebuilds the venue as
  plain data outside the core (ADR 0008). Holding the driver in `Config`
  behind interior mutability would leave the venue out of snapshots.
- **Calling the hidden constructors.** Rejected: an unsupported surface.
  **A mask that filters actions.** Rejected: it replaces admission.
- **D3 (c).** Rejected: the owner accepted (b) restricted as meeting
  vision 3 and 5. **D5 (a) or (b).** Not available.

## Consequences

### 10. What this ADR requires of market-maker-rs (XM5-02b)

The `rl` module exists (MMRS `CHANGELOG.md` 0.7.0; `src/rl/`) but is
bound to the market-maker-rs kernel: `RlSpec` is built only inside
`RlEnv::new` (`src/rl/env.rs:522`), `ObservationSpace::new` and
`feature_vector` are `pub(super)` (`src/rl/spec.rs:391`,
`src/rl/features.rs:153`), and it covers one quoted instrument plus one
hedge lane. No Xynthex profile and no fixture files for consumers were
found in the local checkout. #99 is closed, so the change is slice
XM5-02b, a PR under market-maker-rs#326 (owner authorized; the
requirements below were added to it by one comment). XM5-14 needs a
market-maker-rs release with all of:

1. an `RlSpec` built from a declared profile (section 4) without the
   kernel, with its `SpecId`, so `RlSpec::ensure` checks the spaces
   (test 1 of section 9): an ordered instrument subset with the role of
   each, the depth, the offset and size grids, `max_orders`, and an
   instrument index head;
2. public pure functions over plain inputs: the features of the
   observation, their normalisation and clipping to `f32`, and the
   decoding of the action heads; `xynthex-rl` calls them and keeps no
   copy (ADR 0011);
3. published fixtures where practical: inputs with their expected
   features, and head rows with their expected actions, which XM5-14
   checks against;
4. a venue mark reward variant of `RewardMark` (`src/rl/spec.rs:716`),
   so the `SpecId` fingerprints the reward of section 6. The reward
   itself stays `xynthex-rl`'s own function over the ledger equity at
   the published mark; market-maker-rs computes none of it.

### 11. Amendments and rules

- X-M5 plan: section 4 (`tessera-rl-core` 0.2 is published; #99, #92
  and #100 exist in 0.7.0 and the row for #99 is satisfied by the
  XM5-02b release of section 10); D3 and D5 as decided here; the owner
  decision on D3 in 7.1 and 7.2; XM5-15 needs N-TR3 or its own wheel,
  not N-TR1 alone. ADR 0011: its consequence on N-TR1 likewise, and
  `docs/adr/0011-two-rl-environments.md:17`, which now shares the
  observation and action spaces and leaves each reward to its
  environment. INV-TR: `docs/design/inventory/tessera-rl.md:200-201`,
  where the owner now allows issues on tessera-rl but still no PR or
  branch.
- CORE: 4.2 refers to this ADR; 5.1 and 5.5 name the account events of
  section 4 among the deliveries. CORE 6.2 is unchanged. INV-TR:
  version, crates and Python ids are out of date.
- tessera-rl is used only from a published release. The owner allows
  an issue on tessera-rl when Xynthex needs something more (N-TR1,
  N-TR3 or another); a PR or branch there is still not made from
  Xynthex.
- The three evaluations on `E` share a `RunId` per seed (CORE 7.1), so
  the registry identity must tell them apart (plan D11).

### 12. Amendment of XM5-14 (as built)

Accepted with the review of !168. Each item names the text it amends.

- **Offsets (section 5).** Offsets count from the observed mid, as
  market-maker-rs counts them (`InstrumentSpace::bid_offsets_ticks`), not
  from the touch. With the touch `(b, a)` in ticks, the bid at offset `o`
  is `floor((b + a) / 2) - o` and the ask is `ceil((b + a) / 2) + o`. A
  side with no observed touch, or a price at or below 0, is not quoted,
  and the step info counts it.
- **Hedge (section 5).** (Replaced by section 17 for profiles with
  option slots.) The hedge reduces the agent's known net position
  across the profile instruments, in base units (lots times the lot size
  of each instrument), from its delivered fills. It sells at the observed
  bid when that position is long and buys at the observed ask when it is
  short, IOC, with the size from the hedge instrument's grid. As M4-01, it
  never takes the position past flat: a hedge larger than the absolute
  net position, a flat position or a missing touch sends no `New`, and the
  step info reports the skipped hedge. The cancels of section 5 are still
  sent.
- **Kinds (section 5).** The expiring quote (`QuoteExpiry::Lives`) and
  the hedge in a second instrument (the `cross_hedge` field of the M4-01
  `ActionSpace`, `RlAction::CrossHedge`) are not mapped: a profile that offers them is refused, and
  `step` refuses with a typed error any kind it does not map.
- **Account view (section 4), as built.** The R-M2 lockstep variant
  delivers the controlled agent its execution reports and the published
  marks. It does not deliver funding, settlement or liquidation events, so
  the account view does not see them. The environment therefore requires
  the last decision `b_(max_steps)` to come before the future's expiry,
  and the profile instruments to match the venue's tick and lot. Funding
  reaching the view at its delayed delivery is XM5-14b.
- **Decision step (section 3).** `step_ns` is a multiple of 1 s, the
  interval of R-M2's collateral views, so every decision instant has a
  view; with a fixed inbound latency, `L_max` is that latency.
- **Scenario.** The gate profile quotes the R-M2 future and hedges on the
  perpetual (coordinator decision; `docs/design/lockstep.md` 11).

### 13. XM5-14b (as built)

- **Two controlled agents (test 7).** `EnvConfig::second_agent` adds agent
  3 on the noise trader's account, with the first agent's descriptor and
  step; the noise trader must be off. Both decide at every `b_j`, so each
  batch holds both, in slot order. Each reward is over the agent's own
  account; the episode is `Terminated` when either account is in
  `Default`.
- **Rate limit (test 4).** `EnvConfig::rate_limit` sets the venue's
  per-owner `RateLimit` (CORE admission). It applies to every owner, the
  market maker included, so a test limit must leave the market maker a
  touch. Being venue wide, it is a test device only: it stays out of the
  gate profile and every training profile.
- **Config schema 10.** A lockstep run with a second agent or a rate limit
  writes config schema 10: version 9's blocks, the agents block followed
  by the second agent's record and the rate limit. A run with neither
  still writes version 9, byte for byte.
- **Funding (test 5).** The lockstep hooks deliver each funding flow of a
  controlled account at the marks latency after its funding event; the
  account view records it (`AccountView::funding`). The M4-01 observation
  has no cash feature, so the feature vector does not change; the reward
  reads the collateral views, which carry the booked flow, so the
  `reward_output` filter is unchanged.
- **`DirectView`.** `EnvConfig::direct_view` is refused by `Env::new`
  (`EnvError::DirectView`).
- **Policy hash.** `policy_hash` implements section 7;
  `Env::reset_with_policy` takes each controlled agent's hash at the start
  of the episode, and that episode's lockstep group carries it.

### 14. XM5-16 (as built)

- **Learner (D5 c).** `xynthex_rl::trainer`: a softmax policy over a
  declared set of action rows (the macros), one logit per macro and no
  state input, trained by REINFORCE against the running mean step reward,
  one update per episode. Exploration draws from stream
  `(0x0101, 0, k)` of the training seed for training episode `k`; an
  evaluation episode samples its policy from stream
  `(0x0102, role tag, 0)` of its seed. `f32` with `libm::expf` only.
  The gate macros are the symmetric quotes on the future at each offset
  and size of the gate profile and the two one sided quotes at the touch;
  20 steps; learning rate 4, at most 100. A logit or probability that
  is not finite stops the run (`HarnessError::NonFinite`).
- **What the learner is.** It is an 8 arm bandit: it ignores the
  observations and learns which fixed action row pays best on average.
  That meets D5 (c), a small test only learner inside `xynthex-rl` that
  sees only this environment, and D8 (a), which asks only that the
  trained policy beat its untrained control on `E` by `delta_learn`. It
  is evidence that the loop trains, not a market making strategy.
- **Baseline.** One declared macro at every decision, the tightest
  symmetric quote at the small size; `baseline_hash` is BLAKE3 of the
  domain "xynthex-rl/1 baseline" as an `xenc` string followed by the
  row's encoding. It is reported, not gated (D8 a).
- **Training block.** The block of `xynthex_registry::training` holds
  every field of plan section 6.1 and of section 7. The harness
  (`trainer::validate`) refuses, before any episode runs and naming the
  field: a `scenario_hash` other than the seed free scenario hash (CORE
  7.1) of the training scenario under the profile; a seed rule other
  than section 3's; `n_eval < 10`; `n_train` outside `1..=10000`;
  `n_act` or `n_fill` of 0; a repeated seed in `E` or `E'`; `|E| < n_eval`;
  `|E'| != |E|`; `E` meeting `E'`; a training seed of the rule in `E` or
  `E'`; another baseline or a `baseline_hash` that is not its parameters';
  a score outside the registry's metric ids; a direction other than the
  score's (both scores are a PnL, higher is better); an account other than the
  controlled agent's; `m_learn` under 2 or with more than 2 decimals; a
  target outside the two reference targets; a profile other than the gate
  profile or a `SpecId` other than its; another trainer or version; and
  trainer parameters that do not decode, with a learning rate that is not
  positive, `max_steps` of 0, fewer than two macros, or a macro the
  profile does not decode or the environment does not map.
- **Training scenario.** R-M2 short with the parity arbitrageur off and
  the noise trader on; the controlled agent trades on the arbitrageur's
  account (section 12, "Scenario").
- **Checks after validation.** `train` refuses a block whose target is
  not the running build's `target_triple`, and `register` refuses an
  episode whose manifest records another `target_triple` than the
  block's. `add-training` refuses an episode whose manifest gives another
  scenario hash than the block's, and a direction other than the
  score's.
- **Profile.** A training run never sets the venue wide rate limit, the
  second agent or `DirectView` (section 13).
- **The CI run.** `crates/xynthex-cli/tests/training.rs` runs 24 training
  episodes and the 40 evaluation episodes (`|E| = |E'| = 10`), adds every
  episode with `add`, then `add-training`; the criterion holds, `verify`
  passes, `reproduce` recomputes the scores, and each score equals the
  scored account's net read from the episode's `results.xr`. The run is
  added under a stubbed clean build, as the registry tests do; the gate's
  own run, with the real build, is XM5-18: `xynthex record training`,
  the same block, recorded by `scripts/registry-record.sh` (`docs/ci.md`).
  The test also replays one `Trained` episode under the paced mode, on a
  scripted wall, to its output hash (X-M5 plan 6 item 1).

### 15. Refused actions (XM5-15a, as built)

- **Rule.** (Under the tessera-rl 0.3 binding, refusals go through the
  validation hook and the wrapper's resend: section 16.2.) `Env::step`
  tells two cases apart. An action outside the
  declared `MultiDiscrete` space (a wrong head count, or a head at or past
  its size) is still `EnvError::Action`: nothing is submitted and the
  state does not change (section 3). An action inside the space whose
  heads combine into one the spec refuses (`RlSpec::decode_action` fails,
  for example a kind the instrument does not offer), or that decodes to a
  kind the environment does not map (section 12, "Kinds"), is a
  **refused action**: that agent submits no command for the decision, the
  other agents' actions are submitted as usual, and the episode
  continues. The step info carries the reason (`MappingInfo::refused`).
  Decoding is a pure function of the heads (`decide_action`), so the same heads are always
  refused. A genuine error (an inconsistent venue state, a lockstep
  failure past the submit) still ends the episode `Abandoned`.
- **Penalty.** A refused action is charged as one taped rejection of the
  agent (section 6): `rejections` of the step that starts at its decision
  instant `b_j` counts the venue's rejections in `(b_j, b_(j+1)]` plus the
  refused actions decided in `[b_j, b_(j+1))`; `StepReward::refusals`
  gives the second term. The gate profile's penalty is 0, so the gate
  reward does not change.
- **Taped.** A refusal never reaches the venue, so the input tape cannot
  show it. The manifest records it in a refusals block: schema id 9
  (`identity::SCHEMA_REFUSALS`), version 1, the `xenc` of the sorted
  `(agent id, b_j)` pairs. It is written only when the episode has a
  refusal, after the library extension, and the decoder tells it from the
  library extension by its schema id. As with config schema 10 (section
  13), an episode without a refusal writes the manifest of before, byte
  for byte, so no existing hash, golden or registry entry moves. The block
  needs the lockstep group, is sorted by agent then instant with no pair
  repeated, names only controlled agents, holds no more refusals of an
  agent than its decisions, and never enters the scenario hash; the run
  files also refuse, at write and at replay, an instant that is not a
  decision instant `b_j` of the configuration's step. `ReplayedRun::refusals` reads it, and
  `replay::recompute` and `recompute_for` take it, so a replay recomputes
  each reward given, refusals included (section 9 test 3;
  `crates/xynthex-rl/tests/refused.rs`).

### 16. Binding to tessera-rl 0.3 (XM6-01, X-M6 plan D1 and D4b)

**Pins.** This section is written against:

- tessera-rl `main` at `0eaa55b` (2026-11-18), which carries the host
  API of tessera-rl ADR-0062: the trait `HostEnvironment`
  (`crates/tessera-rl-core/src/host.rs:95`), `HostSeed` (`host.rs:35`),
  and `HostPool` (`crates/tessera-rl-engine/src/host/mod.rs:120`) with
  `AutoReset` `NextStep`, `SameStep` and `Disabled`
  (`crates/tessera-rl-engine/src/options.rs:17`).
- tessera-rl ADR-0065, "Host surface additions for 0.3.0: aborted
  episodes, joint-action validation and a Rust factory", status
  Accepted (2026-11-18), which defines the five additions: abort with a
  reason code, the joint action validation hook, the Rust side factory,
  `initial_agents` and `SPAWNS`. tessera-rl keeps its ADRs outside git
  (its `docs/` is excluded from the repository), so no commit carries
  it; it is pinned by the SHA-256 of the file
  `docs/adr/0065-host-surface-additions-for-0-3-0.md`,
  `8d82c05d9158e1ccd7fc3419e5e08b5d974221d95c3ed38bc9e3432970ee9e63`.
  **Pending:** none of the five additions is on `main` at `0eaa55b`
  (`HostEnvironment::reset` and `step` still take `&mut StepOut`, and
  there is no `validate`, `HostOut`, `initial_agents` or `SPAWNS` on the
  host trait). Every statement below that uses them is pending their
  merge; XM6-07 rechecks them against the 0.3.0 release notes.

**Status of section 2.** Option (b) restricted stayed in force until
XM6-07 merged (16.8). From then on `xynthex-rl` depends on tessera-rl 0.3
(`tessera-rl-core`, and `tessera-rl-engine` with its feature `host`;
the feature is on the engine only) and
implements `HostEnvironment`; the plain types of section 2 stay in use.
The views `Actions` and `StepOut` are then reached through the host
API, which is their supported use (tessera-rl ADR-0062), so the
objection of section 2 no longer applies.

#### 16.1 `HostEnvironment` over the lockstep seam

One `HostEnvironment` instance owns one `Env` (today's
`crates/xynthex-rl/src/environment.rs:260`) and drives the lockstep
seam (DES-LOCK) exactly as section 3 does:

| Host API | `xynthex-rl` |
|---|---|
| `ENV_ID` | `xynthex/Lockstep1-v1` for `A = 1` and `xynthex/Lockstep2-v1` for `A = 2` (the namespace `tessera` is reserved) |
| `ENV_VERSION` | 1, bumped with any change to the outputs below |
| `MAX_AGENTS` | a const generic `A` (coordinator decision): the environment is generic over `A`, and its `new` refuses a profile that does not have exactly `A` controlled agents. `xynthex-rl` registers each of `A = 1` and `A = 2` with `register_host_factory!` under its own id (`ENV_ID` row), so make-by-id builds a pool of the matching width (as built: 16.8, no factory). Slot `i` is the `i`-th controlled `AgentId` ascending (section 7) |
| `TURNS` | `Mixed`: an agent acts at `t` only when it has a decision delivery at `t` (section 3, DES-LOCK 2); `acting` returns that |
| `MASKS` | `false`; the spec's refusals go through `validate` (16.2) |
| `Config` | the declared configuration: scenario, profile, seed rule (16.3), role, `training_ref`, run root (16.5); decoded by `ConfigDecode` from Rust and Python alike (ADR-0065 item 3) (as built: 16.8, not decoded) |
| `new` | validates the configuration as `Env::new` does today, builds nothing that depends on a seed |
| `observation_space`, `action_space` | those of the `RlSpec` built from the profile (section 4, section 5) |
| `reset(seed, out)` | `Env::reset_with_policy` with the run seed of 16.3 and the policy hashes of 16.4; the observations of the decision at `b_0`; no reward |
| `step(actions, out)` | `Env::step` with the actions of the acting agents; rewards (section 6), the flags of section 3 (`Terminated` for the termination of section 3, `Truncated` at `max_steps`) |
| `observe` | the observation computed by the last `reset` or `step` for that agent's decision delivery |

Nothing in the core or the lockstep driver changes: the instance is a
caller of the seam, as the test-only trainer is today.

#### 16.2 Refusals through the joint action validation hook; abort for run faults (D1)

- **Shape and range.** The engine checks every head against its range
  (tessera-rl ADR-0028) before anything else. An action that fails
  there is the engine's error, as `EnvError::Action` is today (section
  15, first case).
- **Refusal.** `VALIDATES = true`. `validate(&self, actions)` applies
  `decide_action` (`environment.rs:815`) to each acting agent's heads.
  It accepts for an instance with no open decision (its episode ended,
  or it is pending its reset under `NextStep`), so no pair is ever
  queued for a run that is already sealed.
  It refuses the joint action when one of them is a refused action of
  section 15 (the spec refuses the combination, or it decodes to a kind
  the environment does not map), with `ActionReject` code 1 and the
  reason `"refused action"`. `decide_action` is a pure function of the
  heads, so `validate` is pure, as ADR-0065 item 2 requires.
- **What a refusal does.** By ADR-0065 a rejected call steps no
  instance and mutates nothing. The decision is therefore not consumed:
  the engine returns `EngineError::ActionRejected` with the lowest
  refused instance. **This changes section 15** at the engine level: a
  refusal rejects the whole call.
- **The resend (coordinator decision).** The wrapper (and so
  `xynthex-rl-py`) does not pass the rejection to the trainer. It runs
  `decide_action` over every instance of the rejected call, not only
  the lowest one reported, queues the refused pairs (below), and resends
  the call with each refused agent's heads replaced by the no-command
  action, `Hold`. Those heads are only a placeholder so the call passes
  `validate`: at `step`, after draining its inbox, the instance treats
  every agent that has a pair for this `b_j` exactly as
  `environment.rs:617` to `627` does today (no map, empty commands,
  `MappingInfo::refused`) and ignores the heads it received for that
  agent. The placeholder never reaches the mapping, because a real
  `Hold` still issues due remembered cancels (`account.rs:511` to
  `519`). So that the placeholder always decodes, `new` refuses a
  profile whose spec does not offer `Hold`. The result is the section 15
  result: the refused agent submits nothing, the others step, and the
  pair is taped. The trainer never sees an exception, which XM6-09b
  requires.
- **The refusals block stays the record.** The refused attempt is
  charged and taped as section 15 says, at the decision instant `b_j`
  it was made for: the `(agent id, b_j)` pair goes to the episode's
  refusals block (schema id 9), at most once per pair however often the
  same decision is refused (the block holds no repeated pair), and the
  penalty of section 6 applies to the step that starts at `b_j`.
  Because `validate` cannot write, the pair reaches the instance
  through the pool wrapper of 16.5: `xynthex-rl` never hands a bare
  `HostPool` to a trainer; its wrapper (Rust, and through it
  `xynthex-rl-py`) catches `ActionRejected`, names the refused agents of
  every instance as above, and queues the pairs in each instance's
  refusal inbox. The instance drains its inbox into the episode's
  refusals wherever it seals a run: at the start of `step` before it
  submits, in a `reset` over a running episode, and in `Drop`. So the
  inbox is empty when a new episode starts. The inbox is the only
  state the wrapper and an instance share (16.5). tessera-rl#285 asks
  for a supported rejection notice, per agent if possible; if 0.3 offers
  one, XM6-07 uses it instead of the inbox, and the record is the same.
- **A consequence of D1 (accepted 2026-11-18).** For the 0.3 binding a
  refusal rejects the whole call at the engine, and the resend restores
  the per agent result. Per agent rejection in the engine stays the
  target: if tessera-rl adds it, the resend goes away.
- **Abort, only for run faults.** `HostOut::abort(AbortCode)` is called
  only at the two sites where `Env::step` ends an episode `Abandoned`
  after the submit (`environment.rs:654` and `:663`; section 15 "a
  genuine error"), after the run is finished as `LockstepEnd::Abandoned`.
  `Drop` (`:803`) has no `HostOut` and aborts nothing. A reset over a
  running episode (`:471`) ends that episode `Abandoned`; that is not an
  abort. Codes: 1 a lockstep failure past the submit
  (`EnvError::Lockstep`) and 2 a fatal venue output, which leave a
  sealed run with its `Abandoned` end; 3 the run files could not be
  written or sealed and 4 the scenario could not be built at `reset`
  (`EnvError::Scenario`), which leave no sealed run. A refusal, a
  termination and a truncation never abort. **Note for XM6-05 and XM6-24 (coordinator decision,
  2026-11-18):** an aborted episode counts toward the episode budget of
  the time box, with or without a sealed run, and is reported apart
  from the episodes that ended normally.

#### 16.3 `HostSeed` to the run seed, and its seed rule

The engine passes `HostSeed { seed, episode_index }`, where `seed` is
`pool_seed + i` for instance `i`, `s + i` after `reset(seed = s)`, or
`s_i` from a list (tessera-rl ADR-0007; `host.rs:31` to `34`), and
`episode_index` counts that instance's resets since its last seeded
reset: a seeded reset sets it back to 0 (tessera-rl
`crates/tessera-rl-engine/src/host/kernels.rs:175` to `179`).

- **Training: rule `xynthex-rl/2 host-episode-seed` (new).** The run
  seed is `keyed(seed, (EPISODE, 0, episode_index))`, the CORE 6.1
  stream seed with the `EPISODE` domain of section 3
  (`environment.rs:32`). With one instance it equals the rule
  `xynthex-rl/1 episode-seed` of section 3 with `training_seed =
  pool_seed`. The training block declares the rule id and three new
  fields: `pool_seed`, `instances` (the instance count) and
  `episodes_per_instance` (a bound on the episodes each instance runs).
  So the training seeds are a function of the declared block and are
  computed in advance, and the harness keeps the check of section 3 that
  they are disjoint from `E` and `E'` (the seeds are computed before the
  first episode).
- **Evaluation: rule `xynthex-rl/2 host-direct` (new).** The run seed
  is `seed` itself. An evaluation pool runs with `AutoReset::Disabled`
  and is reset with the explicit list of `E` or `E'` (one seed per
  instance), so each run seed is a declared seed.
- **Registry.** DES-REG 4.2 (`registry.md:333`) names the rule
  `xynthex-rl/1 episode-seed`. XM6-24 adds the two rule ids above to the
  rules `add-training` accepts, each recomputed from the declared block.

#### 16.4 Auto-reset, one sealed run per episode

Each episode is one run with its own seed and tape (X-M5 D2 (a)), and
`end` seals it (DES-LOCK 6). So:

- **`NextStep`** (training, the Gymnasium default): the step that ends
  the episode seals the run before it returns; the next call's reset
  starts a new run. Allowed.
- **`Disabled`** (evaluation): the trainer resets each instance with
  its declared seed. Allowed.
- **`SameStep`:** refused (**new**) by the wrapper, and on the factory
  path by `xynthex-rl`'s own registration (as built: 16.8, no factory
  path), before the pool is built
  (the engine has no hook to refuse an auto-reset mode). It would be
  sound, since the ended run is sealed before the reset starts, but a
  same-step reset's rewards are scratch, and a same-step reset that
  aborts leaves the instance pending (ADR-0065 item 1): neither gives
  the registry anything, and refusing it keeps one episode per row.

#### 16.5 The evaluation role, `training_ref`, the per episode `policy_hash`, and the run directories

- **Role and `training_ref`** are per pool: fields of the `Config`,
  written into every episode's manifest as `EnvConfig::role` and
  `training_ref` are today (`environment.rs:56`). A pool runs one role.
- **`policy_hash`** is per episode and per controlled agent (section
  7). The host API passes nothing but the seed to `reset`, so the hash
  goes through the pool wrapper: the trainer sets the hashes on the
  wrapper before a reset call, and each instance reads them at its
  `reset` from a board it shares with the wrapper, as
  `Env::reset_with_policy` takes them today. A reset with no hash set
  for a controlled agent is refused by the wrapper before any call that
  can start an episode (coordinator decision): a reset, and under
  `NextStep` a step; never inside `reset`. A pool of role `None` (no
  registry entry) is exempt: it records the zero hash (section 17).
- **The shared state.** The `Config` holds one handle, created by the
  wrapper, to the board, the refusal inboxes (16.2) and an instance
  counter. `new` takes the next counter value as its instance index.
  `HostPool::new` builds the instances in index order
  (`host/mod.rs`, `(0..num_envs).map(|_| E::new(cfg))`), so the index
  equals the pool's; tessera-rl#285 asks tessera-rl to document that
  order, and XM6-07 checks it in a test until then. A handle cannot be decoded from a
  config source, so the factory path (ADR-0065 item 3) builds the pool
  through `xynthex-rl`'s own registration, which creates the handle
  (as built: 16.8, no factory path).
- **One run directory per `HostPool` instance:**
  `<run root>/<instance index>/<run counter>/`, each a sealed run
  directory as today. The run counter is the instance's own, incremented
  for every run it starts, and survives reseeds; it is not
  `HostSeed::episode_index`, which a seeded reset sets back to 0
  (tessera-rl `crates/tessera-rl-engine/src/host/kernels.rs:175` to
  `179`). Two instances never share a directory.

#### 16.6 `initial_agents` and `SPAWNS` (D4b)

Not used in X-M6: every controlled agent of the profile is alive from
the reset to the end of the episode. `initial_agents` keeps its default
(`MAX_AGENTS`), and `SPAWNS` stays `false`, so a spawn would be an
invalid agent event. A later milestone may use them for agents that
join or leave a run.

#### 16.7 What does not change

Sections 3 to 15 hold, except where 16.2 changes section 15. In
particular the tests of section 9 keep their meaning: XM6-07 shows each
one still passes through the host API, and that refusals stay taped in
the refusals block (`crates/xynthex-rl/tests/refused.rs`).

#### 16.8 As built (XM6-07)

- **Release.** `xynthex-rl` depends on `tessera-rl-core` 0.3 and
  `tessera-rl-engine` 0.3 with feature `host` (both from crates.io;
  `scripts/released-deps-gate.sh` passes); the tests add
  `tessera-rl-num` 0.3 for `Seed`. Not the `tessera-rl` facade: it does
  not enable `host` and pulls the classic, games and search crates.
  Rechecked against the published 0.3.0 crates: `HostOut::abort` with
  `AbortCode`, `HostEnvironment::validate` with `ActionReject` and the
  flag `VALIDATES`, `EngineError::ActionRejected` naming only the lowest
  instance, `initial_agents` and `SPAWNS` with the defaults of 16.6, and
  `register_host_factory!` requiring `Config: ConfigDecode`, are as
  pinned above. 0.3.0 has no per agent rejection notice (tessera-rl#285),
  so the inbox of 16.2 stays; `HostEnvironment::new` now documents the
  index order of 16.5, which a test still checks.
- **Code.** `xynthex_rl::tessera`: `LockstepHost<A>` implements
  `HostEnvironment` with the table of 16.1 (`TURNS` `Mixed`, `acting`
  from the open decision; `VALIDATES` true; `MASKS` and `SPAWNS` false);
  `LockstepPool<A>` is the wrapper of 16.2 and 16.5 (resend with `Hold`,
  the policy board, `SameStep` refused). `max_episode_steps` is refused
  by the wrapper, as `SameStep` is (16.4): the engine truncates without
  telling the instance, which would leave the run to be sealed
  `Abandoned`. A run root an earlier pool wrote to is refused at
  construction: the run counter starts at 0 with every pool, so every
  seal would fail. The module `host` keeps the two
  lockstep hosts of section 18; the binding is its own module.
- **Make-by-id.** Both ids are registered with `register_host!` (their
  metadata) only. `register_host_factory!` decodes the `Config` from a
  config source, and the shared handle of 16.5 cannot be decoded, so the
  pool is built by `LockstepPool::new`; XM6-09a decides the Python path
  (D2). This amends 16.1 (rows `MAX_AGENTS` and `Config`), 16.4
  (`SameStep` on the factory path) and 16.5 (the factory path): there is
  no factory path in XM6-07.
- **`Env`.** Four additions serve the host and change nothing else:
  `Env::step_refusing` (an agent named refused is stepped as a refused
  action whatever its heads; `Env::step` is it with none),
  `Env::note_refusals` (the queued pairs of the open decision, taped once
  when a reset or `Drop` seals the run) and `Env::with_counter_dirs`
  (run directory `<run counter>`, the instance directory made with its
  first run); `Env::abandon` seals a running
  episode `Abandoned` before an abort. The run counter now moves before
  the write, so a failed write never shares a directory with the next
  run.
- **Abort codes.** As 16.2, with one widening: any error of `step`,
  before or after the submit, aborts with code 1 (unless it is one of
  codes 2 to 4) and seals the run `Abandoned`; the engine's range check
  and the open decision make the pre-submit ones (`Agents`, `Action`,
  `Finished`, a refused submit) unreachable. `Observation` and `Reward`
  are code 1. An episode `Terminated`
  at `b_0` is reported by the next `step`, since a reset reports no
  episode end.
- **`Send`.** A host instance must be `Send`. The R-FULL core shared its
  journal buffer with the tape writer through `Rc<RefCell<_>>`; it is
  now `Arc<Mutex<_>>` (never contended), with no change to any output.
- **Evidence.** `crates/xynthex-rl/tests/tessera.rs`: both ids and the
  flags; the seed rules; the refusals of 16.4 and 16.5; the hook
  rejecting a bare `HostPool` call; two instances over three `NextStep`
  episodes, one run directory each, with the tapes, refusals blocks,
  rewards and policy hashes of the same actions sent through
  `Env::step` (section 9 tests 3 and 6 through the host); two controlled
  agents with per agent refusals (test 7); refusals in several instances
  of one call; the host's parts of tests 1, 4 and 5 (the heads, an
  out of range head as the engine's error, `DirectView` refused); a
  write fault aborting with code 3 at a step and at a reset, the
  instance pending and reset by the next `NextStep` step, and nothing
  else aborting; `Env::note_refusals` taping a queued pair once at
  `Drop`; `add` and `verify` of a pool episode with refusals; and the
  instance order. Codes 1, 2 and 4 are checked by the code table only
  (`Env::new` makes them unreachable without fault injection), and the
  `Terminated` at `b_0` path is reached by no scenario of the tests.
  This amends 16.7: tests 2, 4, 5 and 8 are properties of `Env` below
  the host; they hold through it because a pool episode has the tape
  and the rewards of `Env::step`. The section 9 tests are unchanged and
  pass, as does `tests/refused_registry.rs` (XM6-08), rerun unchanged.

#### 16.9 As built (XM6-09a)

- **D2 against 0.3.0.** `register_host_factory!` accepts a third party
  crate, but it decodes the `Config` from a config source, and the shared
  handle of 16.5 cannot be decoded (16.8). So `xynthex-rl-py` is the plain
  wrapper of D2: `xynthex_rl_py::Pool` builds a `LockstepPool` with
  `LockstepPool::new` (role `None`, rule `host-episode-seed`, `NextStep`)
  and holds no logic of its own; its controlled agents are the pool's
  (`LockstepPool::controlled`, added here). The pyo3 module
  `xynthex_rl_py._native` (feature `python`, off in the workspace build)
  exposes it, with `close` sealing a running episode.
- **Fixed configuration.** `Pool` runs the R-M2 lockstep variant
  `Rm2Config::short`, arbitrageur off, and `noise_every = 0` with two
  agents, under `gate_profile(max_steps)`; XM6-09b and XM6-11 widen it if
  they need another scenario or profile.
- **Parity.** `crates/xynthex-rl-py/tests/fixtures/parity.json` holds one
  episode's action rows (two refused) and its sealed hashes and refusals;
  `tests/parity.rs` checks them through `Env::step` and through the
  wrapped pool (with each step's observations and rewards), a two agent
  episode against `Env::step`, and `python/tests/test_parity.py` through
  the wheel.
- **Lock and gate.** `crates/xynthex-rl-py/requirements.lock` is hash
  pinned (uv, universal, Python 3.12 or later): maturin, Gymnasium,
  PettingZoo and N-PY1. `scripts/released-deps-gate.sh` refuses a git,
  path or URL source, another index, an option line or an option in a
  marker, a hash not joined to its requirement or not 64 hex digits, an
  entry with a blank or comment line, a trailing backslash, an empty lock,
  an unpinned or local version, `xynthex-rl-py` itself under any PEP 503
  spelling, and a pyproject that is absent, has a table other than
  `[build-system]`, `[project]` and `[tool.maturin]`, or a direct
  reference, URL or dotted `tool.` key; `released-deps-selftest` checks
  each refusal's reason on fixtures; both are in `make ci`.
- **The wheel.** `make python-check` builds the wheel from the checkout
  with maturin from the lock, prints the commit, whether the tree is
  clean and the wheel's SHA-256, and runs the Python parity episode; CI
  runs it in the job `python:linux-x86_64` (after clippy of the feature
  `python`) and in `check:macos-aarch64`. A training block records
  `xynthex-rl-py` by that version, commit and SHA-256, never from the
  lock (DES-MARL 7.4). PyPI publication is a separate deliverable.
- **Split.** XM6-09a: the package, `Pool`, the lock and the gate. XM6-09b:
  the PettingZoo and Gymnasium wrappers of DES-MARL 2.2 and 2.3 and the
  `VecEnv` of DES-MARL 7.2 (coordinator decision). XM6-11: the trainer.

#### 16.10 As built (XM6-09b)

- **N-TR2 against tessera-rl 0.3.0 on PyPI.** Not used: its `pz.py` and
  `gym.py` wrap only a host object of "host protocol 1" that a wheel
  registers under the entry point group `tessera_rl.envs` (its own
  layout, output buffers and fp policy), and their infos are generic
  (`aborted`, `abort_code`, `pending_reset`). They carry neither a
  refused agent's reason nor the step info of DES-MARL 2.2, nor the
  policy board of 16.5 or the roles of 16.3. So `xynthex-rl-py` wraps the
  pool itself (D2 fallback).
- **The pool, widened.** `LockstepPool::step_info` gives each slot's
  `StepInfo` of the last call (dropped commands, skipped hedge and quote
  sides, the refusal's reason; `None` for a slot that did not act or an
  auto-reset step), written by the host at each step and cleared at each
  reset and call. `xynthex_rl_py::Config` adds the role (`none`,
  `training`, `baseline`, `control`, `trained`, `noise-floor`) with its
  seed rule (16.3: `host-episode-seed` for `none` and `training`,
  `host-direct` for the evaluation roles), `training_ref` and the auto
  reset (`NextStep` or `Disabled`); a role other than `none` needs
  `training_ref`, and an unseeded reset of an evaluation role is
  refused. `Pool` adds a seeded reset, the spaces, the abort codes and
  the step info. `policy_hash` is exposed to
  Python.
- **The wrappers.** `xynthex_rl_py.pz.XynthexParallelEnv` (DES-MARL 2.2:
  one instance, `Disabled`, `agent_<i>` by slot, a missing or extra key
  raised before anything is submitted, `ActingError` when the acting set
  is not every agent, a refusal in the info, never raised);
  `xynthex_rl_py.gym.XynthexGymEnv` (2.3, one agent; two refused);
  `xynthex_rl_py.vec.XynthexVecEnv` with `XynthexCallback` (7.2: role
  `training`, `NextStep`, entry `i * A + a`, `set_policy_hash` before the
  first reset, later resets never reseed, the reset transition, the
  budget and stop, `close` sealing the running episodes `Abandoned`, and
  `model_policy_hash` over the SB3 policy's parameters in order). An
  aborted episode ends truncated, with `aborted` and `abort_code` in every
  agent's info; an aborted reset raises `AbortError`.
- **Evidence.** `python/tests/test_pz.py`: `parallel_api_test` on both ids,
  a refused action returning normally with `refused` in that agent's info
  and one pair in the refusals block (the refused agent's id, at the same
  instant whichever agent is refused), a missing or extra key, a seeded
  reset repeating its input hash and another seed changing it, an
  unseeded evaluation reset refused, an abort ending truncated. `test_gym.py`: `check_env`, two agents refused, a
  refusal in the info. `test_vec.py`: reset refused before the hash; PPO
  with the callback stopping on the budget, every episode sealed; a step
  after the budget refused; a close mid episode sealing it.
  `tests/roles.rs` (Rust, in `make ci`): an evaluation role's policy,
  seed rule, manifest and seed count, and the step info of a refusal. The
  first two run in `make python-check` (runtime packages of the lock);
  `test_vec.py` needs Stable-Baselines3 and torch and runs with
  `PY_FULL=1`, on macOS only in CI.

### 17. Amendment by XM6-02 (DES-MARL)

Accepted with the review of !187. Each item names the text it amends;
`docs/design/marl.md` (DES-MARL) holds the detail.

- **Termination (section 3).** For a profile whose instrument head names
  relative series slots (DES-MARL 4.1), "every profile instrument has
  settled" is not a termination: the window is never empty while the
  chain lists. The episode ends `Terminated` on a `Default` of any
  controlled account, or `Truncated` at `max_steps`. Settlement and
  exercise inside the episode are delivered to the account view and
  enter the reward through the equity of section 6 (XM6-23).
- **Hedge (section 12).** For a profile with option slots the hedge
  reduces the agent's net delta (DES-MARL 4.4) instead of its base
  position: the options, the perpetual hedge lane and every linear
  position of the agent, in base units. The hedge sells when the net
  delta is long and buys when it is short, IOC, at the observed touch of
  the hedge lane. Its size is the grid size, capped by the net delta
  converted to hedge lots and rounded toward zero, so it never takes the
  net delta past flat in lots; a cap of 0 lots, or a missing touch, sends
  no `New` and the step info reports the skipped hedge. The cancels of
  section 5 are still sent. The R-M2 profile keeps section 12.
- **Role `None` (section 16.5).** A pool of role `None` writes no
  registry entry; its reset may come with no seed (the next
  `episode_index` of the pool seed, rule `host-episode-seed`) and with no
  policy hash (the zero hash is recorded). It exists so the PettingZoo
  and Gymnasium API tests can call their unseeded resets (DES-MARL 2.4).
  The Python constructors default to role `None` with pool seed 0.
  Every other role keeps the refusal of 16.5.
- **Last decision before expiry (section 12, `environment.rs:318`).** The
  requirement that `b_(max_steps)` come before the future's expiry stays
  for the R-M2 profile. It no longer applies to a profile with option
  slots once XM6-23 delivers settlement to the account view; until then
  it holds for every profile.

### 18. The lockstep host over R-FULL (XM6-22, as built)

- **Scenarios.** The lockstep host of sections 3 and 13 runs over R-FULL,
  the R-M3 variants and the library scenarios of DES-SCEN
  (`xynthex_scenarios::lockstep_rfull`), beside the R-M2 variant of
  section 12. The R-FULL hooks run unchanged and are wrapped.
- **Controlled agents.** `RFullConfig::controlled` declares `count` agents
  from id 41, each on the account of its number, endowed as every agent
  (DES-MARL 3). One profile for all: one descriptor, tier `External`, one
  decision step (DES-MARL 1). Validation requires a step of whole seconds
  (section 12), at most the run, a `think` of whole milliseconds and
  `think + L_max < step` with `L_max` the fixed inbound latency (section
  3). That the scenario stop falls after `b_(max_steps)` stays the
  environment's check, which knows `max_steps`.
- **Deliveries.** The decision timer is the only decision delivery.
  Execution reports, the marks with the index, listings, settlements and
  the funding flows of the agent's account are recorded at their delivery
  (the marks latency after their input for the last four) and returned
  with the next decision delivery (sections 4 and 12; DES-MARL 4.1).
- **Run files.** The controlled record sits in the R-FULL agents block at
  its own config version; the run is written hash only with clock mode
  `Lockstep`, tier `External`, the lockstep group and the refusals, and
  replays with the R-FULL replay, which checks each refusal instant and
  returns the refusals. The seed free scenario hash a training block
  declares is `lockstep_rfull_scenario_hash`.
- **Lifecycle (XM6-23 part 1).** The host also delivers, at the marks
  latency after their input, the settlement or exercise row of the
  agent's account and its part of the liquidation and ADL records
  (`Report::Lifecycle`), cut to the account (section 4; review of !200):
  a `Due` list cut to the account, its own pass records (started, plan,
  earmark, ended), as an ADL counterparty its own close lines with the
  ADL figures (`Y`, `Y'`, `N`, `N_all`), and as the bankrupt side its
  lots per instrument with the same figures, never another account's
  ids, ranks or lots. The account view applies them in part 2.
- **Environment (XM6-23 part 2b).** `Env` runs either host
  (`EnvConfig::scenario`: R-M2, or R-FULL, an R-M3 variant or a library
  scenario; `xynthex_rl::host`). On R-FULL the controlled agents are 41
  and 42, the profile is checked against the listing at `t_0`
  (`rfull_gate_profile` quotes the near future and hedges on the
  perpetual), and the episode may span an expiry: the account view
  absorbs the lifecycle reports, a settlement makes the instrument flat,
  and the episode ends only on `Default` or at `max_steps` (section 17).
  Rewards read the collateral views, so settlement cash enters them at
  its instant; they recompute from the replayed tape
  (`replay::replay_rfull`). The benchmark scores from the tape: an
  episode's `summary.xr` ledger net is its accounts' collateral change.
  A rate limit is R-M2 only. The fills of the venue's liquidation orders
  on a controlled account (a `ReduceOnly` pass) reach its agent as
  execution reports at the marks latency, so the view's position follows
  the pass.
- **Options mapping (XM6-10a).** `xynthex_rl::options` maps an action of
  market-maker-rs 0.10's `OptionsProfile` in process: the agent's view of
  the delivered listing, index mark, positions and orders; slots resolved
  by `OptionsProfile::resolve_slots`; quotes, one sided orders and cancels
  on a slot as section 5; window cancels for known orders on a series in
  no slot; on the hedge lane a marketable IOC at the touch against the
  DES-MARL 4.4 net delta, the grid size capped by `hedge_cap_lots`
  (section 17), nothing before the first index mark nor past
  `max_orders` on the side; a row that does not decode is refused (section
  15). The order bookkeeping and drop rule are shared with the single
  instrument mapping. `options_gate_config`: `E_w = 2`, `K_w = 5`, the
  perpetual, the R-M3 9 s day, `sigma_delta = 0.5`, offsets 1, 2, 5, 10 ticks,
  sizes 1, 2, 5, 10 lots, `max_orders = 4` (DES-MARL 4.1 as built). The
  baselines of XM6-17 and the agent of XM6-10b call it.
- **Options agent (XM6-10b).** `xynthex_rl::options_env::OptionsEnv`:
  `reset` and `step` over R-FULL with the `OptionsProfile` spaces, one
  or two agents on their own accounts, `max_commands` the profile's
  `gate_max_commands` (9) declared to the run; a row outside the
  `MultiDiscrete` space is an error, a row in it that does not decode is a
  refused action (section 15); rewards as section 6 per agent, recomputed
  from the replayed tape by `replay::recompute_trading_for` (XM6-10d).
  `EquityChange` reads the own collateral view at the marks latency
  (section 4 as amended, coordinator decision;
  `options_env::observed_trading_equity`). Rust only: the
  pool, the host ids and the Python surface are XM6-10c.
- **Mapping home (XM6-17a).** The options mapping, its order bookkeeping
  and the view reports live in `xynthex-agents`, below
  `xynthex-scenarios`, so that the in process baselines of XM6-17 run in
  a re-simulated run; `xynthex-rl` re-exports them unchanged.
- **Public trades (XM6-17b0).** In a run with controlled agents, feed 0
  follows every listed instrument from its listing to its delisting, and
  each feed 0 delivery carries its input's public trades (instrument,
  price in ticks, lots, taker side; no order ids) to every controlled
  agent (`Report::Trades`, `ViewReport::Trades`), at that batch's market
  data latency. They arrive unfiltered; the account view and the policy
  observation ignore them for now. Runs without controlled agents keep
  feed 0 on the listing at `t_0`, so no AFAP tape changes; lockstep tapes
  change where a series lists after `t_0`.

### 19. The options environment behind the pool (XM6-10c, as built)

- **Common core.** `xynthex_rl::core_env::Core<M>` holds what does not
  depend on the view or the mapping: the per episode policy hashes
  (`reset_with_policy`, section 7), the refusals of sections 15 and 16.2
  (`step_refusing`, `note_refusals`), the episode ends of section 3, the
  rewards of section 6, the counter directories of 16.5, the seal,
  `scenario_hash`, `is_finished` and each agent's `AgentSlot`. A
  `Mapping` gives the view, the observation, the decoding of a row and
  its refusal, the reward's `penalty` and `f32_unit`, and the step info.
  `Env` is `Core<ProfileMapping>` (the M4-01 profile and its
  `AccountView`); `OptionsEnv` is `Core<OptionsMapping>` (the options
  profile, its `OptionsView` and the hedge lane's `AccountView`). The
  R-M2 and R-FULL tapes, the lockstep parity fixture and the options
  episode hash of XM6-10b are unchanged.
- **Hosts (amends 16.1).** `tessera::Host<M, A>` and `tessera::Pool<M,
  A>` are generic over the mapping; `LockstepHost<A>` and
  `LockstepPool<A>` keep their names over `ProfileMapping`, and
  `OptionsHost<A>` and `OptionsPool<A>` stand over `OptionsMapping`. The
  ids are `xynthex/Lockstep1-v1` and `xynthex/Lockstep2-v1` for the
  M4-01 profile, and `xynthex/Options1-v1` and `xynthex/Options2-v1` for
  the options profile, each registered with `register_host!`, outputs
  version 1. The options observation is `Box[observation_len]` of `f32`
  in `[-1, 1]` (274 at the gate: 20 slots of 13 features, the hedge
  lane's 11 and 3 agent features), the action `MultiDiscrete` of
  `action_head_sizes` (`[6, 21, 4, 4, 4]` at the gate).
- **Refusals (16.2).** `validate` refuses a joint action holding a row
  the options profile does not decode (a hedge on an option slot, a quote
  on the hedge lane, a head outside the grid its kind reads); the pool
  resends it with the `Hold` row on slot 0 (`[0, 0, 0, 0, 0]`,
  `options_hold_heads`), and the instance steps that agent as refused, so
  the refusal is taped and charged as from Rust. An options mapping error
  (a delivered listing that names a series twice, a net delta the
  profile refuses) aborts the instance with code 1 (`ABORT_LOCKSTEP`);
  the refusals queued for that decision are taped before the seal.
- **Step info.** `StepInfo::options` carries the options mapping's own
  fields of `OptionsInfo`: the instrument named, an empty slot, the
  window cancels and the commands submitted.
- **Python (D2).** `xynthex_rl_py::Config::env` selects the environment:
  `Lockstep` (R-M2 short), or `Options` with a library row of DES-SCEN 7
  (each on the live process of XM6-14, ADR 0017) and the fundamental's
  feedback (`Exogenous`, or the linear impact term of XM6-13, recorded in
  each manifest and in the scenario hash). From Python, `env="options"`,
  `scenario=` and `feedback=(lambda, cap)`.
- **Training block.** The format 2 profile records the reward's
  `penalty` and `f32_unit` beside the options `SpecId`, which does not
  fingerprint them (DES-REG 12.1).
