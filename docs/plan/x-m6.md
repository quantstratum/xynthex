# X-M6 plan: full RL environment, live fundamental, performance and the reference benchmark

Status: for review, 2026-11-18 (main at 5e546022, after X-M5 closed and
XM5-15a merged).
It is built from vision sections 3, 4.2, 4.8, 5, 6 and 8, ADRs 0006,
0007, 0011 and 0016, `docs/design/registry.md` (DES-REG),
`docs/design/metrics.md` (DES-METRICS), `docs/design/scenarios.md`
(DES-SCEN), the X-M4 plan (XM4-07b open item) and the X-M5 plan
(`docs/plan/x-m5.md`), whose XM5-15 it carries.
Milestones use the prefixes of ADR 0013: `X-` for Xynthex and `BL-` for
the sibling-crate backlog.

The v1 roadmap of vision section 7 ended at M5. X-M6 is the first
milestone past it; its row in vision section 7 records the scope the
owner accepted on 2026-11-18 (six blocks, section 1.1).

As in X-M5, this plan does not fill in what the design documents leave
open. Each gap is a design slice (section 3.1) that merges first, and a
decision in section 7.

## 1. Scope

Exit criteria: "a multi-agent RL agent trains against the live process
and beats the market-maker-rs baseline on the benchmark by a declared
margin; the result reproduces from the registry on x86_64 Linux and
aarch64 macOS; N is met on x86_64".

### 1.1 Built in X-M6

| Block | Area | Source | Content |
|---|---|---|---|
| 1 | tessera-rl 0.3 (XM5-15 carried) | X-M5 plan XM5-15; ADR 0016 sections 2, 8, 15; vision 4.8 | `xynthex-rl` moves from `tessera-rl-core` 0.2 to tessera-rl 0.3 and its host API (`HostEnvironment`, `HostPool`); refusals go through the 0.3 joint action validation hook (abort with a reason code only for run faults, D1); a registry `add` and `verify` test with an episode that holds refusals |
| 2 | Full RL environment | vision 3, 5; ADR 0011; ADR 0016 section 7 | multi-agent from Python (PettingZoo), Gymnasium single-agent from Python, an RL agent that quotes options (not only the 8-arm bandit of XM5-16) |
| 3 | Live fundamental | vision 3, 5; ADR 0006; ADR 0017 | amended by XM6-03 (N-OCS1 fallback): the internal `xynthex-kernels` process running live on the simulated clock as the fundamental source (OptionChain-Simulator is not used); ADR 0006 endogenous feedback as a declared run parameter |
| 4 | Performance | vision 8; ADR 0007 | the admission remedy of ADR 0007 (per account and instrument aggregates); B4 re-measured on both reference hosts; ADR 0007 superseded with the new N by CORE 14 (0.5 when the median is at least 1.0) |
| 5 | Reference benchmark | vision 6; DES-METRICS; DES-REG | fixed scenarios, market-maker-rs baseline strategies, standard metrics, every figure citable from the registry |
| 6 | Open debt | xynthex#1, xynthex#2; X-M4 plan XM4-07b | `q_min` covers one parity package per leg; the liquidation ordering policy; a distinct `ReduceOnly` reject reason on the wire |

What exists today (main at 5e546022), so the slices describe real
deltas:

- **RL binding.** `xynthex-rl` depends on `tessera-rl-core = "0.2"` and
  `market-maker-rs` 0.9 with feature `rl`
  (`crates/xynthex-rl/Cargo.toml`). It uses only the plain types of
  ADR 0016 section 2 (D3 (b) restricted); there is no tessera-rl
  `Environment`, no `HostEnvironment` and no Python package. Refused
  actions are taped in a manifest refusals block (schema id 9, ADR 0016
  section 15, XM5-15a, !177).
- **Trainer and baseline.** The gate trainer is a test-only learner in
  `crates/xynthex-rl/src/trainer.rs` (D5 (c)); the baseline is one
  declared macro, the tightest symmetric quote at the small size
  (ADR 0016 section 14). The gate compared the trained policy with its
  control, not with the baseline (D8 (a)).
- **Fundamental.** GBM with compound Poisson jumps on `libm`, with the
  DES-SCEN regimes (`crates/xynthex-kernels/src/fundamental.rs`). No
  crate of the workspace depends on OptionChain-Simulator, and no code
  path feeds order flow back into the fundamental.
- **Admission.** Each admission is linear in the account's resting
  orders; ADR 0007 names it the bottleneck (63 % of the profile of a 1 minute
  base run on linux-ref) and proposes the aggregates. N = 0.2 is the gate figure; B4
  median 0.655 on x86_64 at `b650b85`, 1.561 on the M4.
- **ReduceOnly.** A refusal because the account is `ReduceOnly` is
  `AdmissionReject::InsufficientCollateral`
  (`crates/xynthex-core/src/risk.rs:446` maps `PreTrade::ReduceOnly` to
  it).
- **Lockstep scope.** Lockstep exists only for R-M2: `LockstepRm2`
  (`crates/xynthex-scenarios/src/lockstep.rs:70`), and `Env` is bound to
  `Rm2Config` (`crates/xynthex-rl/src/environment.rs:19`). The library
  scenarios are R-M3 variants (`docs/design/scenarios.md:41-62`), so no
  lockstep run covers settlement, exercise, liquidation or ADL in the
  account view (XM6-22, XM6-23).
- **Registry.** `xynthex-registry` with `add`, `add-training`,
  `verify`, `reproduce`, `retire` and the gate list (DES-REG), and the
  `registry:reproduce` jobs on both targets (XM5-17).

### 1.2 Not in X-M6

- **Transfer claims between the two environments (ADR 0011).** A policy
  trained in Xynthex is not evidence about the market-maker-rs
  backtester environment, nor the reverse.
- **Venue snapshots, `EnvPool` fork and restore.** Still excluded: the
  core state is not plain data (ADR 0016 section 2). The host API of
  tessera-rl 0.3 does not need them.
- **Re-simulation of lockstep runs.** Still refused (CORE 11 item 2);
  the evidence is replay of the recorded tapes (ADR 0016 section 8).
- **The BL-M4 and BL-M5 research issues** (crosswalk 2.5, 2.6). They
  consume X-M6.
- **Excluded from v1** and still excluded: inverse contracts, real L3
  data, cross-venue legs, delivery (ADR 0012); multiple underlyings and
  real connectivity (vision 9).

## 2. Repository layout changes

| Crate | Change | Rules |
|---|---|---|
| `xynthex-rl` | tessera-rl 0.3 host API; the options quoting agent's profile; the multi-agent group | outside the core set (CORE 10.2); never called during replay |
| `xynthex-rl-py` (new, D2) | the Python package: Gymnasium and PettingZoo wrappers over the host API | the gate uses a wheel built from the recording checkout, from a hash pinned lock (XM6-09a); PyPI publication is a separate deliverable; no logic of its own beyond the wrappers |
| `xynthex-kernels` | the live fundamental seam over the internal kernel (ADR 0017; OptionChain-Simulator is not used), and the feedback term | in the core fingerprint: one early MR shows every existing golden unchanged with the adapter off (CORE 2.4 rule 5) |
| `xynthex-core` | admission aggregates (ADR 0007 remedy); `ReduceOnly` reject reason; liquidation ordering | core rules; every output change bumps the schema and moves goldens once, listed in the MR |
| `xynthex-scenarios` | lockstep host over R-FULL and the library scenarios (XM6-22, XM6-23) | test only; run files keep their versions for existing goldens |
| `xynthex-registry` | benchmark records, new `gate.txt` lines, the item 2 verdict in `verify --gate` (XM6-24, XM6-25) | DES-REG rules unchanged otherwise |
| `xynthex-cli` | the registry commands for benchmark records (XM6-25) | as X-M5 |
| `xynthex-bench` (new, D9) | the reference benchmark: the scenario set, the baseline roster, the result table built from registry entries | agent crate bans (`docs/ci.md`); reads the registry, never writes a tape |

Rules that hold for all of them: metrics are still computed after the
run from the tape (X-M5 section 2); Xynthex still defines no metric
formula (ADR 0010).

## 3. Slices

Every slice is one MR with the consensus of the reviewers the owner
names (REVIEWER-2 and REVIEWER), signed commits and `make pre-push`
clean. Sizes as in X-M5: **S** one component and its fixtures, **M**
one bounded vertical slice. Owners are assigned by the coordinator when
the plan is accepted. Slices added by the review of !178 take the ids
XM6-22 to XM6-26, so the earlier ids keep their meaning; slices found
while building the benchmark take XM6-27 to XM6-29.

### 3.1 Design (merges first)

| Id | Size | Slice | Depends on | Acceptance |
|---|---|---|---|---|
| XM6-01 | S | ADR 0016 amendment: the binding to tessera-rl 0.3 | none | applies D1. Merges against a pinned tessera-rl commit and the tessera-rl ADR that defines the five additions. States: how `xynthex-rl` implements `HostEnvironment` over the lockstep seam; refusals through the joint action validation hook, abort only for run faults (D1); the map from `HostSeed` to the run seed and its seed rule id (DES-REG 4.2, `registry.md:333`); the auto-reset mode, given one sealed run per episode (D2 of X-M5); the channel for the evaluation role, `training_ref` and the per episode `policy_hash`; one run directory per `HostPool` instance; `initial_agents` and `SPAWNS` not used in X-M6 (optional later, D4b) |
| XM6-02 | S | DES-MARL: the multi-agent and Python environment | 01 | the PettingZoo parallel API (D3) and how a lockstep batch of several controlled agents at one `t` maps to it; the Gymnasium single-agent view; the observation and action spaces of the options quoting agent (instrument head over the chains, per series quote); `step_ns` against the 18 s span of the library scenarios; the reward per agent (ADR 0016 section 6); the released Python PPO or IPPO trainer of D4 and its training block. The D2 packaging rule is applied by XM6-09a |
| XM6-03 | S | ADR 0017: the live fundamental; ADR 0006 accepted | none | applies D5 and D6 and moves ADR 0006 out of "proposed". If N-OCS1 is not ready when this slice closes, it records the fallback of section 4 and amends block 3. The OptionChain-Simulator interface needed live (a step function on the simulated clock with an injected stream), its number boundary (`libm`, no FMA, CORE 8.4), which keeps it `CrossPlatform`; how the DES-SCEN mechanisms (scheduled jump, regime, pull) exist in that process, or else XM6-14 grows from S to M; the linear impact feedback term of ADR 0006 (inputs from the tape, parameters) and its number boundary (exact traded lots converted to `f64`, IEEE basic operations only, no FMA), recorded in the manifest and in the scenario hash; the imbalance kernel left to a later milestone; what claims each mode supports (ADR 0006 consequences) |
| XM6-04 | S | ADR 0007 successor: the admission aggregates and the N threshold | none | applies D7. The aggregates per account and instrument, their update rules on every output that changes a reservation or a margin term, and the property test against the full recomputation (XM3-18b extended). Declares the threshold before measuring: B4 median at least 1.0 on the x86_64 reference host, which closes the real-time gap of `vision.md:163`; the B4 protocol on both hosts with the host load record of XM3-21; the gate evidence is a rerun at the exit commit in XM6-21 |
| XM6-05 | S | DES-BENCH: the reference benchmark | 02 | applies D8, D9, D10. Fixes: one policy for all five scenarios or one per scenario; the scoring account; `nu` per scenario, with the control evaluated on `E` and `E'` of each; how the in-process baseline and the lockstep policy share account, endowment, latency and cadence; the ADR 0006 mode of the benchmark runs. Also: the market-maker-rs baselines (only exact `Decimal` strategies if XM6-26 is not released for a baseline; never a `SamePlatform` baseline in the gate), their parameters, the score, the margin, the seed sets; the training budget of the time box: the episode count declared in the training block binds; wall hours are reported, not gated (wall time enters no hash) of gate item 2; the result table and how each cell cites a registry entry; the size arithmetic of the entries against the store limits (one library entry is about 5.3 MiB, the limit is 512 MiB, DES-REG 5, `registry.md:462-511`), or the amendment of the limits. Applied in `docs/design/bench.md`: the 512 MiB limit stays, benchmark entries keep inputs, the results hash and a summary, and training and tuning entries go to a gate store (DES-BENCH 10) |
| XM6-06 | S | Debt decisions: `q_min`, liquidation ordering, `ReduceOnly` reason | none | applies D11, D12, D13. xynthex#1: manifest validation `q_min >= package`; xynthex#2: the ordering policy declared per run in ADR 0009 (or its successor), default largest maintenance margin first, second policy cash recovery first, with the example of the issue; the new reject reason: its core variant and `xenc` tag, its S1 name and number (gateway.md 12.1), FIX, SBE and WS renderings, the goldens it moves |
| XM6-24 | S | DES-REG amendment: benchmark records and the gate | 05 | the training block fields of ADR 0016 16.3 (`pool_seed`, `instances`, `episodes_per_instance`) and the seed rules `xynthex-rl/2 host-episode-seed` and `host-direct`; the benchmark record (training, evaluation and baseline entries of several scenarios, accounts and baselines; today `TrainingBlock` holds one scenario, one account and one baseline, `training.rs:91`); new `gate.txt` lines (today `gate.txt` takes exactly one training line, `training_ops.rs:606`); the baseline role and the scenario hash checks (`registry.md:586-593`); the item 2 verdict and the time boxed negative result recomputed by `verify --gate`; the vacuity checks (a missing scenario, baseline, seed or evaluation fails); the DES-MARL 7.3 fields (trainer id, packages with versions and wheel hashes, PPO parameters, `A` and the account per slot, the options profile, scoring, ADR 0006 mode) and their validation. Amended by XM6-05: DES-REG amendment B (DES-BENCH 10.1: the benchmark entry form with `summary.xr` and `results_hash`, baseline and tuning entries with no tape), the benchmark group with role `Baseline` or `Tuning` and `training_ref`, the gate store and its root hash (DES-BENCH 10.3), the section 4.1 shared item checks; the 512 MiB limit stays |

### 3.2 RL environment

| Id | Size | Slice | Depends on | Acceptance |
|---|---|---|---|---|
| XM6-07 | M | `xynthex-rl` on tessera-rl 0.3 (crates.io 0.3.0; as built in ADR 0016 section 16.8) | 01, N-TR4 | rechecked against the 0.3.0 release notes; refusals through the joint action validation hook (D1), abort only for a run fault; the environment implements `HostEnvironment`; `HostPool` runs several episodes, one run directory each; every ADR 0016 section 9 test still passes; refusals stay taped in the refusals block; **merges only when tessera-rl 0.3.0 is on crates.io and PyPI** (vision 4.8; `scripts/released-deps-gate.sh`) |
| XM6-08 | S | Registry test: an episode with refusals | none; rerun after 07 | `add` of a lockstep episode whose manifest holds a refusals block; `verify` passes, and fails on one flipped byte of that block; `reproduce` replays it and recomputes every reward with the refusals (ADR 0016 section 15). Starts now on the 0.2 binding; rerun unchanged after XM6-07 |
| XM6-22 | M | Lockstep host over R-FULL and the library scenarios: controlled agents, hooks, scenario hash, run files | 02 | the lockstep driver of `LockstepRm2` generalised to R-FULL and the R-M3 variants of DES-SCEN: controlled agents and their hooks; the lockstep scenario hash and the run files write and replay; `Env` no longer bound to `Rm2Config`; a scripted controller episode on each library scenario replays to its output hash; provides the per name lockstep scenario hash of a library scenario for given slots, the controlled binding `verify --gate` needs (DES-REG 12.5 as built); if the lockstep hash depends on the slots, the one benchmark record per scenario check must resolve the name per record (DES-REG 12.5 as built) |
| XM6-23 | M | Lockstep account view and termination over the lifecycle | 22 | settlement, exercise, liquidation and ADL reach the controlled agent's account view at their delayed delivery (ADR 0016 section 12); the episode ends by `Default` or by truncation at `max_steps`, never on a settlement (DES-MARL 6; ADR 0016 section 3 as amended by XM6-02), and settlement and exercise inside the episode reach the view and the reward; rewards recomputed from the tape across those events equal those given; the lifecycle account view the benchmark rows score (DES-REG 12.5 as built); with XM6-22, records the feedback term in the lockstep manifests so `verify --gate` reads the feedback record's mode from its episodes, not only from the block (DES-REG 12.5 as built); lands in two parts: part 1 delivers the lifecycle events (settlement, exercise, liquidation, ADL) to the controlled agents of the R-FULL lockstep host, reads the feedback a manifest records (`feedback_of`) and adds an R-FULL lockstep episode to a registry with `--form episode`; part 2 brings the live adapter and a feedback record to the R-M2 lockstep host, the strict `verify --gate` check of the mode read from the feedback run's episodes, and `Env` over R-FULL with the account view, termination and rewards over the lifecycle (part 2a, the R-M2 feedback record and the strict gate check, may land first); the host delivers no insurance draw: ADR 0016 section 4 is amended to drop `InsuranceDraw` from the account reports (the draw follows a `Default`, which ends the episode, and the reward reads the collateral views); if the account view needs the exact ADL cash of the bankrupt side, part 2 carries `(instrument, lots, at_mark)` per close, still without counterparty ids |
| XM6-09a | M | Python packaging (`xynthex-rl-py`) | 02, 07, N-TR4 | applies the D2 rule against the 0.3.0 release; one Python episode gives the tape hashes of the same actions sent from Rust (the XM5-15 acceptance); a hash pinned Python lock; `scripts/released-deps-gate.sh` extended to refuse git, path and URL Python sources, run in `make ci`; the gate run uses a wheel built from the recording checkout, and PyPI publication is a separate deliverable (as built in ADR 0016 section 16.9) |
| XM6-09b | S | Gymnasium and PettingZoo | 09a | the PettingZoo and Gymnasium wrappers of DES-MARL 2.2 and 2.3 and the `VecEnv` of DES-MARL 7.2 over `xynthex_rl_py::Pool` (coordinator decision; the wheel is built from the checkout, not taken from the lock); the PettingZoo parallel API test passes on the multi-agent env; the Gymnasium `check_env` passes on the single-agent view; a refused joint action is a refusal, not an exception (as built in ADR 0016 section 16.10) |
| XM6-10a | M | The options quoting agent, part 1: the in process options mapping | 02, 22, 23, 26 | `xynthex-rl::options` on the market-maker-rs release of XM6-26 (`OptionsProfile`; ADR 0011: no local copy): the agent's view of a moving window of series from its delivered reports only; slot resolution (DES-MARL 4.1); the mapping of the options action to core commands with the known and pending rules, `max_commands` and the drop rule (ADR 0016 sections 5, 12); window cancels; the hedge of ADR 0016 section 17 with the net delta of DES-MARL 4.4; tested on a scripted R-FULL lockstep episode; the baselines of XM6-17 and the agent of part 2 call it |
| XM6-10b | M | The options quoting agent, part 2 | 10a, 09b | an agent that quotes options series (not the 8-arm bandit) over the part 1 mapping, with the spaces of DES-MARL taken from a market-maker-rs release (ADR 0011: no local copy); per agent rewards recomputed from the tape equal those given, per step; entry condition (XM6-17d2): `max_commands` 9 declared for the real options environment, its decisions measured against `gate_max_commands`. **As built:** `xynthex_rl::options_env::OptionsEnv` over R-FULL and the library rows, one or two agents; observation and heads from `OptionsProfile` (`observation`, `action_head_sizes`, `decode_action`); `max_commands` is `gate_max_commands` (9) declared to the run and its manifest, and every decision's asked commands are recorded (`OptionsEpisode::asked`); per agent rewards recompute from the replayed tape step by step (`tests/options_env.rs`: six decisions of jump crash in `make ci`, the five library rows of 16 decisions in `make gate` with the most commands per decision pinned, 7 on jump crash and 2 elsewhere); `EquityChange` from the own collateral view at the marks latency (ADR 0016 section 4 amended); the options fixtures of market-maker-rs run in `tests/options_spaces.rs`. Rust only: the pool and Python are XM6-10c |
| XM6-10c | M | The options environment behind the pool | 10b, 09b | `OptionsEnv` gains what `Env` has: `reset_with_policy` (per episode policy hash, DES-MARL 7.2 and test 7), counter directories (ADR 0016 16.5), `note_refusals` and `step_refusing` (16.2), `scenario_hash`, `is_finished` and the `AgentSlot` in the observation; a common core generic over the view and the mapping shared with `Env`, which also makes `LockstepHost` generic; a `HostEnvironment` with ids `xynthex/Options1-v1` and `xynthex/Options2-v1` (amends ADR 0016 16.1 and DES-MARL 2.1), observation `Box[observation_len]` (274 at the gate), action `MultiDiscrete(action_head_sizes)`, a `Hold` row for the resend of 16.2; an environment and scenario selector in `xynthex_rl_py::Config` (the five library rows, the live variants of XM6-14, the `feedback` of XM6-13) with `OptionsInfo` in the info; the training block records the options `SpecId` with `penalty` and `f32_unit`, which the options `SpecId` does not fingerprint; a Python against Rust parity test and `parallel_api_test` on the new ids. **As built:** `xynthex_rl::core_env::Core<M: Mapping>`, with `Env = Core<ProfileMapping>` and `OptionsEnv = Core<OptionsMapping>`; `tessera::Host<M, A>` and `Pool<M, A>` generic, `OptionsHost` and `OptionsPool` registered as `xynthex/Options1-v1` and `xynthex/Options2-v1` (ADR 0016 section 19); `Hold` row `[0, 0, 0, 0, 0]`; `xynthex_rl_py::Environment` (`Lockstep`, or `Options` with a `Row` and a `Feedback`), `StepInfo::options`; `training2::Profile` gains `penalty` and `f32_unit`; tests `tests/options_host.rs`, `xynthex-rl-py/tests/options_parity.rs` with its fixture, and in Python `test_parity.py` on both fixtures and `parallel_api_test` on both options ids (`test_pz.py`) |
| XM6-10d | S | Reward on the trading result | 10b | the equity of the reward and of `EquityChange` is ECON 10.3 minus the revaluation of the endowment, the definition of `account.trading_net` (`xynthex-registry` `training_ops2.rs`), so the sum of `r` is the score less the penalties; `reward_output` keeps the published mark of the endowment lane; `f32_unit` and `OptionsScales.equity` set on the scale of the trading result; amends ADR 0016 section 6 and DES-MARL 6. **As built:** `xynthex_rl::reward::trading_equity_at` (the view's equity less `q_0 * base_quantum * mark` of the spot lane before that view, half to even), `trading_step_reward` and `endowment_traded`, through the `Mapping` hooks `reward` and `ended` of the core (XM6-10c); `options_env::observed_trading_equity` for `EquityChange`; `replay::recompute_trading_for` equals every reward given, step by step; an account whose XYZ is no longer its endowment ends the episode `Terminated`; `OPTIONS_F32_UNIT` 10 USDC and `OptionsScales.equity` 100, with step rewards -43.32 to 0.62 and `EquityChange` -43.37 to 0.85 on the five rows of 16 decisions, both pinned under 50; gate `SpecId` `o1-a1-r0-e1-5282c52255a60221fadd909f66cd97c5`, output hashes unchanged. The sum of `r` is the score's change up to the last view at or before `b_N`: what trades after it and before the stop is in the score only, pinned as a tail per account (0 on every row but jump crash, -0.177921 on its first account) |
| XM6-11 | M | The multi-agent trainer and the training run | 05, 10b, 10c, 10d, 14, 16, 22, 23, 25 | the released Python PPO or IPPO trainer of D4 at its pinned version (section 4), `External`, evidence by replay only; two or more controlled agents train in one run on the live process (XM6-14); at least one training run with feedback on; the training block holds every parameter DES-BENCH and DES-MARL name, validated before the first episode; stops at the DES-BENCH training budget; tapes and results added with `add-training`. Amended by XM6-05: five benchmark runs (one per scenario, one attempt each) and the feedback run, `A = 2`, 1024 episodes each, wall hours measured and reported (DES-BENCH 8) |

### 3.3 Live fundamental

| Id | Size | Slice | Depends on | Acceptance |
|---|---|---|---|---|
| XM6-12 | M | The live fundamental adapter in `xynthex-kernels` | 03 | the internal kernel of the fallback (ADR 0017; OptionChain-Simulator is not used) steps on the simulated clock from the `FUNDAMENTAL` stream; with the adapter off every golden keeps its hashes; a golden with it on has equal input and output hashes on both CI targets |
| XM6-13 | M | Feedback as a declared run parameter | 12 | the ADR 0017 feedback term; the manifest records the mode and its parameters and the scenario hash covers them; an exogenous run with the term present but off gives the hashes of a run without it; an in-process feedback golden has equal input and output hashes on both CI targets and `resim` reproduces both; a feedback run replays to its output hash |
| XM6-14 | S (ADR 0017: the DES-SCEN mechanisms exist in the internal kernel) | Library variants on the live process | 12, 13 | the five DES-SCEN scenarios on the live process (the internal kernel, ADR 0017), each with its occurrence condition (X-M5 plan 6.2) and its ADR 0006 mode stated; registry entries for each |

### 3.4 Performance

| Id | Size | Slice | Depends on | Acceptance |
|---|---|---|---|---|
| XM6-15 | M | Admission aggregates (ADR 0007 remedy) | 04 | the property test against the full recomputation on every input of R-M2 and R-FULL; every golden keeps its output hash (the results are exact and equal); admission cost constant in the resting orders on a B4 sweep |
| XM6-16 | S | B4 re-measured; ADR 0007 superseded | 15 | B4 on linux-ref (x86_64) and the M4 (aarch64) on the merged code with the host load record; the threshold of XM6-04 met on x86_64; the new N by CORE 14 (0.5 when the median is at least 1.0); vision section 8 amended; the XM3-21 regression baselines moved to the new figures |

### 3.5 Benchmark, registry, upstream and debt

| Id | Size | Slice | Depends on | Acceptance |
|---|---|---|---|---|
| XM6-25 | M | `xynthex-registry` and `xynthex-cli`: benchmark records and gate lines | 24 | DES-REG as amended by XM6-24; `add` of a benchmark record; `verify --gate` recomputes the item 2 verdict (or the recorded negative result) from the entries; every vacuity check has a negative test; `reproduce` covers the new lines. Amended by XM6-05: recomputes `b*_s`, the noise floor and the paired conditions of DES-BENCH 6 and the tuning choice; `reproduce` covers the summary form and the gate store; the gate verdict depends on `reproduce` at each baseline and tuning entry's commit, which validates the scores `verify --gate` reads from `summary.xr` |
| XM6-26 | M | Upstream: market-maker-rs spaces of the options quoting agent and baselines on a `libm`, no FMA path (N-MM6) | 02, 05; none in Xynthex | a PR in market-maker-rs, as XM5-02b: the observation and action spaces of DES-MARL (ADR 0011), with the profile constants they fingerprint in the `SpecId`, and the net delta function of DES-MARL 4.4 on `libm` with no FMA contraction, with cross-architecture fixtures (x86_64 and aarch64) for the spaces and that function; each baseline DES-BENCH names computes on `libm` with no FMA contraction, with cross-architecture fixtures per baseline; released. Narrowed by XM6-05: the only baseline to port is `mm-as` (Avellaneda Stoikov); GLFT is not used (DES-BENCH 5). **Done:** released in market-maker-rs 0.10.0: the options spaces with `SpecId`, `net_delta` on `libm` with no FMA and cross-architecture fixtures (x86_64, aarch64), and `avellaneda_stoikov` on `libm` with fixtures; Xynthex uses it from XM6-10a |
| XM6-17a | S | The options mapping in `xynthex-agents` | 10a | `xynthex-rl::orders` and the view and mapping half of `xynthex-rl::options` move to `xynthex-agents` (with the view reports and lifecycle events they read), re-exported by `xynthex-rl` and `xynthex-scenarios`; no change in behaviour, shown by equal hashes of R-M2 `Env` episodes and the options lockstep test; DES-REG 9 and DES-BENCH 4.1, 9 and 10.1 state where the baselines live and how re-simulation reaches them |
| XM6-17 | M | Benchmark harness and baseline roster (`xynthex-bench`) | 05, 10a, 17a, 14, 25, 26 | split (XM6-17b) into 17b0 (public trades), 17b, 17c and 17d, which together cover this acceptance: each baseline is a market-maker-rs strategy from a release, `CrossPlatform`, with its parameters in the manifest; one registry entry per scenario, seed and baseline; the DES-METRICS figures of each entry's `results.xr` (PnL decomposition, adverse selection, fill ratio, parity deviation) are reported beside the score; the result table is built from the registry alone and each cell names its `entry_id`. Amended by XM6-05: the slot rule and the 8 points of DES-BENCH 4 and 5, run in process through the `xynthex-rl` mapping; the tuning on `U_s`; measures the entry sizes (DES-BENCH 10.2), the gate store replay time on both hosts (10.3) and the per pipeline cost of about 330 replays and 500 re-simulations per target (with `none` and `mm-as`), with the remedy of 10.4; provides the per name in process hash of the benchmark variant and the baseline manifests' latency, `think` and decision instants that `verify --gate` binds (DES-REG 12.5 as built); measures the summary size (kind 2 frames copied whole) |
| XM6-17b | M | Baselines in process: the baseline block, the baseline agents and the baseline run | 05, 10a, 17a, 14, 25, 26 | `RFullConfig::baselines` at R-FULL config version 9, absent bytes unchanged; the baseline agents of `xynthex_agents::baseline` (the slot rule of DES-BENCH 4.2, the mapping of 4.3, `none`, `mm-grid`, `mm-depth`, `mm-adaptive` from market-maker-rs 0.10); the in process run on the controlled slots, written `CrossPlatform` and re-simulated by `resim_into`; after XM6-17b0 (public trades) |
| XM6-17c | M | Benchmark harness (`xynthex-bench`): entries and group | 17b | the roster's 8 points and their hashes; the baseline configuration and benchmark group (with `step_ns`, `max_steps` and the options `SpecId`, checked by `add-benchmark` against the training block); baseline and tuning runs written by `xynthex bench baseline`; a tapeless entry added and reproduced by re-simulation; the result table from a benchmark record with each entry's DES-METRICS figures; no baseline entry is registered until XM6-17c2 |
| XM6-17c2 | M | Benchmark scenario binding and the two DES-BENCH decisions | 17c | (a) the scenario binding: the in process scenario hash check of `add-benchmark` uses a scenario hash computed without the baseline record; `with_scenario_bindings` wired in `xynthex-cli`; `add-benchmark` end to end; (b) the lead's decisions: in DES-BENCH 4.3 a side whose needed offset exceeds the widest grid offset is declined, not clipped; mm-depth's `target_depth` excludes the agent's own resting size (the view keeps its own order sizes); DES-BENCH 4.3 and 5.1 updated, hashes repinned |
| XM6-17d1 | M | Benchmark end to end and the trading score | 17c2 | initial orders in the baseline block and a library run where the baseline hedge fires, pinned; `account.trading_net` (`account.net` less the endowment's revaluation), the default score of the R-FULL rows, a slot that never trades scoring 0; the five row end to end with real records, baseline and tuning entries, `add-benchmark` and `verify --gate`, its refusal of a weak feedback record (gate item 1), in `make bench-e2e` and its own Linux CI job (minutes, not `make gate`); the baselines' `max_commands` 9 is the controlled runs' (the end to end checks it); a slot with no side is not cancelled again while its cancel awaits its outcome |
| XM6-17d2 | S | Benchmark measurements | 17d1, 27, 28 | as built: `make bench-measure` (the end to end, then `bench-sizes`, its entry sizes, deterministic, and `bench-times`, serial `reproduce` times), on linux-ref and on the M4 (one W1 window under the quiet host rule), recorded beside the estimates of DES-BENCH 10.2 to 10.4 with host and commit; the nightly store replay needs parallel runs (a proposal, not built); `max_commands`: `gate_max_commands` (`2 * max_orders + 1`, 9), and a plain test over the options environment of every library row pins the most commands one decision asks for with its script and seed (8 on jump crash, 2 elsewhere); the cap can act when more than 7 orders leave the window at once, and then the drop rule of ADR 0016 section 5 applies; the 10.4 remedy for the check job: `make ci-check` plus three `test-shard` jobs and `test-shards-check`, measured on pipeline 9079 |
| XM6-27 | S | Perpetual book one sided at decision instants | 17d1 | proven from the recorded inputs: the linear maker refills a side 2 ms after each mark, the marks fall on the decision instants, so a side the levered account swept (10 lots at `t_0 + k + 0.5 s`, jump crash) was still empty when the slots' orders arrived; fixed by `RFullControlled.decision_offset` (hashed, R-FULL config versions 10 and 11), `rfull::LIBRARY_DECISION_OFFSET` = 0.25 s on the library rows (the maker's refill unchanged), the lockstep and baseline hashes repinned; the one sided windows that remain (jump crash's liquidation, funding squeeze's buys, liquidity withdrawal's window) documented in DES-BENCH 4.1 and asserted by the gate test `perp_book.rs`; an entry condition of 17d2 and of the mass registration of benchmark entries |
| XM6-28 | S | Registry staging race | 17d1 | concurrent `add_with` calls on one registry shared its staging (each cleared all of `.staging/`) and the index's temporary file, so one removed another's files (seen in the end to end adding the library entries in parallel); fixed with an exclusive lock on `registry/.lock` held by `add`, `add-training`, `add-benchmark`, `retire` and `repair` (std `File::lock`), with a store also on `<store>/.lock`, always after the registry's; `.lock` made by `init` (create, as the writers open it) and accepted by `verify` only when empty, at the root and in the store; readers (`verify`, `gate-ids`, `reproduce`) take no lock and can fail once during an add (DES-REG 4.4); tests: eight threads adding to one registry, two registries adding to one store, `repair` racing a stored add, and two `xynthex registry add` processes at once; an entry condition of 17d2 and of the mass registration of benchmark entries, with 27 |
| XM6-29 | S | Flaky FIX test `fix_sending_time_excluded` | none | `crates/xynthex-scenarios/tests/fix_sessions.rs`: it failed once in a `make pre-push` on linux-ref (XM6-27, head c37f1a07) and passed on 5 reruns; it asserts that the `Debug` text of the taped inputs contains neither `2030` nor `20261112`, a substring check that wall time or ids in that text can hit by chance; no seed (live session, wall clock). Cause, confirmed by the failing assertion (`fix_sessions.rs:1809`): the text was the `Debug` of the taped `(seq, key, input)` triples, and each `OrderKey` holds its time, the sim time of a driver paced on the real wall in ns, whose digits held `2030` or `20261112` by chance; no client time reached a record. Fixed (!215): `SendingTime` (52) and `TransactTime` (60) are parsed from the sent frame, and the check is by field: no key time equals a client time and no input holds a client time's text or ns; a regression test feeds a key whose ns holds both substrings |
| XM6-18 | S | xynthex#1: `q_min` covers one parity package per leg | 06 | the rule of D11; a manifest that breaks it is refused; the parity gate goldens and figures listed if they move |
| XM6-19 | S | xynthex#2: the liquidation ordering policy | 06 | the per run ordering of D12 in the liquidation path and the manifest (default largest maintenance margin first, so existing goldens keep their hashes; cash recovery first as the second policy), with the issue's example as a test of each; goldens that move listed; margin-rs used from a release. Coordinator decision (2026-11-18): XM6-19 can close with `cash-first` refused at validation; the test of the `cash-first` ordering is a follow-up after the margin-rs release, so the exit does not wait on margin-rs |
| XM6-20 | M | `ReduceOnly` reject reason on the wire | 06, 15 | the core output variant and `xenc` tag; the S1 name and number; FIX, SBE and WS renderings with their tests; every golden that holds such a refusal moves once, listed in the MR; a follow-up MR records the touched entries at the merge commit on `main` (`scripts/registry-record.sh`, as XM5-18), replaces `gate.txt` and retires the old entries, which stay valid in the meantime |

### 3.6 Exit

| Id | Size | Slice | Depends on | Acceptance |
|---|---|---|---|---|
| XM6-21 | M | Exit gate: training run, benchmark table, registry reproduction, B4 rerun | 07 to 20, 22 to 26 | section 6, with the B4 rerun at the exit commit. **Closed (negative):** 0 of 5 rows beat D10 (section 6.2, benchmark record `b6b044d5`); X-M6 closed with the negative result by owner decision, 2026-11-26 |

### 3.7 Order and parallelism

```
01 -> 02, 07
02 -> 05, 09a, 10a, 22
03 -> 12
04 -> 15
05 -> 11, 17, 24, 26
06 -> 18, 19, 20
07 -> 08 (rerun), 09a
09a -> 09b
09b -> 10b
22 -> 23
22, 23 -> 10a, 11
10a -> 10b, 17a
17a -> 17b0 -> 17b -> 17c -> 17c2 -> 17d1 -> 27, 28 -> 17d2
10b -> 11
12 -> 13, 14
13 -> 14
14 -> 11, 17
15 -> 16, 20
16 -> 11 (the run is measured on the remedied core)
24 -> 25
25 -> 11, 17
02 -> 26
26 -> 10a
26 -> 17
07 to 20, 22 to 26 -> 21
```

**Can start now, in parallel:** the design slices XM6-01, 03, 04 and 06,
and XM6-08 on the 0.2 binding. XM6-01 merges against a pinned tessera-rl
commit. XM6-07 starts on a git dependency to tessera-rl main once the
five additions (abort with a reason code, the validation hook, the Rust
side factory, `initial_agents`, `SPAWNS`) are on tessera-rl main; the
hook and the abort code are not there yet. It cannot merge before
tessera-rl 0.3.0. XM6-15 and the debt slices do not touch the RL path
and can run beside it. The longest leads are upstream: N-TR4 and XM6-26
(N-OCS1 is not used, ADR 0017).

## 4. Upstream issues

Facts checked on 2026-11-18: tessera-rl main carries the host API
(`HostEnvironment`, `HostPool`); 0.3.0 is not published, and before it
tessera-rl adds abort with a reason code, an optional joint action
validation hook, a Rust side factory, `initial_agents` and a `SPAWNS`
flag, under review in an ADR of tessera-rl. `xynthex-rl` pins
`tessera-rl-core` 0.2 and market-maker-rs 0.9. No Xynthex crate depends
on OptionChain-Simulator.

Update (XM6-07): tessera-rl 0.3.0 is on crates.io and PyPI with the
five additions, and `xynthex-rl` depends on `tessera-rl-core` and
`tessera-rl-engine` 0.3 (ADR 0016 section 16.8); N-TR4 is met.

The rule stays "released before merge" (vision 4.8): a `[patch]` or git
dependency is allowed on a branch, never on main, for Rust crates and
Python packages alike.

| Id | Status for X-M6 | Gates | Fallback |
|---|---|---|---|
| N-TR4: tessera-rl 0.3.0 on crates.io and PyPI with the host API and the five additions above (supersedes N-TR1 and N-TR3 of X-M5) | **met**: 0.3.0 is on crates.io and PyPI with the host API and the five additions; `xynthex-rl` depends on it from XM6-07 (ADR 0016 section 16.8) | XM6-07, 09a, and everything after them | none (coordinator decision): the exit is held until 0.3.0 is on crates.io and PyPI |
| N-TR2: PettingZoo adapter | `python/tessera_rl/pz.py` and `gym.py` are in tessera-rl v0.2.0 on PyPI; the host API they would wrap is unreleased until 0.3.0; used if they fit the host API, otherwise `xynthex-rl-py` wraps the host API itself (D2); **not used** (XM6-09b): the 0.3.0 adapters wrap only a host protocol 1 object and carry no refusal reason, step info, policy board or role (ADR 0016 section 16.10) | XM6-09b | the wrapper in `xynthex-rl-py` |
| N-PY1: the Python trainer package (PPO or IPPO, D4) at a pinned version | chosen in DES-MARL 7.1 (`docs/design/marl.md`): Stable-Baselines3 PPO with a shared policy over the `VecEnv` of `xynthex-rl-py`; hash pinned in the lock of XM6-09a | XM6-11 | none: a released package only |
| N-OCS1: OptionChain-Simulator live process (a step function on an injected clock and stream, no precomputed path) | not started; vision 5 calls it a gap. Fallback applied by XM6-03 (ADR 0017): OptionChain-Simulator 0.5.0 has no step on an injected clock and stream | XM6-12, 13, 14 if used | decided: if not ready when XM6-03 closes, the internal kernel of `xynthex-kernels` runs live on the simulated clock with the ADR 0006 feedback term, block 3 is amended, and the exit is not held |
| N-OS1: OptionStratLib `libm` backend | needed if the live process prices through OptionStratLib | XM6-12 if used | none: the live process stays `CrossPlatform` (D5); price through the core `b76` |
| N-MM6: market-maker-rs release with the options quoting spaces of DES-MARL and the baselines on a `libm`, no FMA path with cross-architecture fixtures per baseline (XM6-26) | **met** (XM6-26 done): market-maker-rs 0.10.0 is on crates.io with the options spaces of DES-MARL 4 and the profile constants they fingerprint in the `SpecId`, `net_delta` on `libm` with no FMA contraction with fixtures checked on x86_64 and aarch64, `hedge_cap_lots`, and `avellaneda_stoikov` on `libm` with its fixtures | XM6-10a, 10b, 17 | none for the spaces (ADR 0011); for baselines, DES-BENCH lists only exact `Decimal` strategies; no `SamePlatform` baseline in the gate |
| margin-rs ordering option: a declared order of the liquidation plan, at least "cash recovery first" beside today's largest maintenance first (`src/liquidation.rs:1522`) (XM6-06, ADR 0014 4.1) | not filed | XM6-19 (`cash-first` only) | none (coordinator decision (a)): a manifest that declares `cash-first` is refused until the release; `largest-mm` needs nothing |

## 5. Sibling crates

| Crate | Role in X-M6 | Constraint |
|---|---|---|
| tessera-rl | the host API, Python packaging, PettingZoo and Gymnasium surface | issues only from Xynthex (X-M5 owner rule, 2026-11-14); 0.3.0 from crates.io since XM6-07 |
| OptionChain-Simulator | not used in X-M6 (ADR 0017, N-OCS1 fallback); a candidate for a later milestone | issues only; no PRs without the owner; used from a release; determinism rules of CORE 8.4 |
| market-maker-rs | spaces (ADR 0011), metric definitions (ADR 0010), the baseline strategies (XM6-26) | changes through issues and PRs there (X-M5 owner authorization, 2026-11-14) |
| margin-rs | the liquidation plan of xynthex#2 | never writes balances (ADR 0009) |
| arbitrage-rs | the parity package of xynthex#1 | the version X-M5 pins |

**Rule for policies and trainers** (X-M5, unchanged): a lockstep
controller is `External`; its run is reproducible through its tape only.
**Rule for transfer claims** (ADR 0011, unchanged).

## 6. Exit gate

X-M6 is done when all of the following hold on the merged code:

1. **A multi-agent RL agent trains against the live process.** A
   training run of XM6-11, with at least two controlled agents, on a
   scenario whose fundamental is the live process of XM6-12
   (the internal kernel, ADR 0017); its manifest records the ADR 0006
   mode, and at least one such run has feedback on (D6). It meets the
   learning criterion of X-M5 6.1 against its own control.
2. **It beats the baseline on the benchmark by the declared margin.**
   On every one of the five benchmark scenarios, the trained policy's
   mean score over the held-out seeds `E` beats the best market-maker-rs
   baseline of that scenario in the declared direction by at least the
   margin, a multiple of that scenario's noise floor `nu` (X-M5 6.1)
   declared before the run (D10), and the paired condition on the same
   seeds holds (DES-BENCH 6). Scores are exact `Decimal` from
   `xynthex-metrics`. **Time box (coordinator decision):** if the margin
   is not met within the training budget DES-BENCH declares (the
   episode count of the training block; wall hours are reported only), the negative result is recorded in the registry with
   the same evidence and `verify --gate` recomputes it, and the exit goes
   to the owner for decision instead of blocking indefinitely.
3. **It reproduces from the registry on both targets.** Every training,
   evaluation and baseline entry of items 1 and 2 is in the registry;
   `registry:reproduce` replays each to its `output_hash` and recomputes
   its results hash on x86_64 Linux and on aarch64 macOS, and re-simulates
   every baseline entry (all `CrossPlatform`); baseline and tuning
   entries hold no tape and are re-simulated, not replayed (DES-BENCH 10.1); `verify --gate` recomputes
   the verdicts of items 1 and 2 (XM6-25). It cannot pass vacuously.
4. **N is met on x86_64.** B4 rerun at the exit commit meets the
   threshold of XM6-04 (median at least 1.0) on the x86_64 reference
   host.
5. **Debt closed.** xynthex#1 and #2 closed by merged MRs; the
   `ReduceOnly` reason renders on FIX, SBE and WS.
6. **Released dependencies only.** tessera-rl 0.3, market-maker-rs, margin-rs and every Python package the
   gate uses are published releases (vision 4.8), checked by
   `scripts/released-deps-gate.sh` for Rust and Python sources
   (OptionChain-Simulator is not used, ADR 0017).

### 6.1 XM6-11 training runs

The second attempt (DES-BENCH 6; the first is discarded there). At commit `1be0c7b` with trainer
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

### 6.2 Exit gate result (XM6-21)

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

## 7. Decisions

Decided by the coordinator on 2026-11-18 (review of !178).

| Id | Question | Outcome |
|---|---|---|
| D1 | Refusals under tessera-rl 0.3 | the joint action validation hook refuses before the step and the refusals block stays the record; abort with a reason code only for run faults (`Abandoned`) |
| D2 | Python packaging | a package of our own, `xynthex-rl-py`; if the 0.3 Rust side factory accepts a third party crate, it registers through it, else it is a plain wrapper over the host API. XM6-09a applies the rule against the 0.3.0 release |
| D3 | PettingZoo API kind | parallel: a lockstep batch decides all controlled agents at one `t` |
| D4 | Trainer as gate evidence | a released Python PPO or IPPO at a pinned version (N-PY1); the run is `External` and the evidence is replay only (ADR 0016 section 8) |
| D4b | `initial_agents` and `SPAWNS` | not needed in X-M6 (fixed agents per episode); optional later |
| D5 | Live process determinism | `CrossPlatform` |
| D6 | Feedback form | linear impact on signed traded volume first; an imbalance kernel later. Gate item 1 needs one run with feedback on |
| D7 | Admission aggregates scope | reservations and margin terms per account and instrument, as ADR 0007; threshold B4 median at least 1.0 on x86_64 |
| D8 | Benchmark scenarios | the five library scenarios: jump crash, vol spike, funding squeeze, expiry pinning, liquidity withdrawal |
| D9 | Benchmark home | new crate `xynthex-bench`; entries in the registry (XM6-24, XM6-25) |
| D10 | Margin and baseline | a declared multiple of the noise floor, against the best baseline per scenario, on every benchmark scenario; time boxed by the DES-BENCH training budget |
| D11 | xynthex#1 | manifest validation `q_min >= package` on every leg |
| D12 | xynthex#2 | liquidation order declared per run; default largest maintenance margin first (today); cash recovery first as the second policy |
| D13 | `ReduceOnly` reason | a new core output variant; a follow-up MR to XM6-20 records the touched entries at the merge commit on `main` (`scripts/registry-record.sh`), replaces `gate.txt` and retires the old entries; the old entries stay valid in the meantime |
| N-TR4 | tessera-rl 0.3.0 not released | met: 0.3.0 released; no fallback needed |
| N-OCS1 fallback | live OptionChain-Simulator not ready | if not ready when XM6-03 closes, keep the internal kernel in `xynthex-kernels`, run it live on the simulated clock with the feedback term, amend block 3; the exit is not held |
