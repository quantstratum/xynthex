# tessera-rl inventory (for Xynthex)

Repository: GitHub `joaquinbejar/tessera-rl`. Inspected clone: `main` at
`547d9893040c6c45079efcaea3fd86d06c8db995` (2026-11-01T18:39:36+01:00). Remote `main` has moved one
commit since the clone (see section 2); that commit was read through the GitHub API only. All paths
are relative to the repo root and refer to `547d989` unless marked otherwise.

## 1. Purpose

Tessera is a Rust engine for writing and running reinforcement learning environments, with cheap
snapshot, restore and fork, bit-exact determinism and a native multi-agent model, exposed to Python
through Gymnasium, PettingZoo and PufferLib compatible interfaces (`README.md:5`,
`crates/tessera-rl/src/lib.rs:5`). Environments are written once in Rust as plain-data state plus
static `reset`/`step`/`observe` functions, and the engine runs batched pools of instances
(`crates/tessera-rl-core/src/env.rs:36`, `crates/tessera-rl-engine/src/pool.rs:88`). It is an
environment engine; it ships no learning algorithms in Rust.

## 2. Version and crates.io / PyPI status

- Workspace version `0.1.0` for every member (`Cargo.toml:30`), edition 2024, `rust-version =
  "1.95"`; toolchain pinned to `1.99.1` (`rust-toolchain.toml`).
- Members: `tessera-rl` (facade), `tessera-rl-core`, `tessera-rl-num`, `tessera-rl-macros`,
  `tessera-rl-engine`, `tessera-rl-classic`, `tessera-rl-py` (`publish = false`,
  `crates/tessera-rl-py/Cargo.toml:6`), plus tools `math-oracle`, `bench-runner`, `connect4-ref`,
  `spikes/layout` (`Cargo.toml:5`).
- crates.io (API queried 2026-11-01):
  - `tessera-rl`, `tessera-rl-core`, `tessera-rl-num`, `tessera-rl-macros`: published, only version
    `0.0.1`, created 2026-11-01 18:16 to 18:18 UTC, owner `joaquinbejar` (four crates reserved). These are not the `0.1.0` code in the
    workspace; they look like name reservations (inference from version mismatch and date).
  - `tessera-rl-engine`, `tessera-rl-classic`, `tessera-rl-py`: 404, not published.
- PyPI: `tessera-rl` and `tessera_rl` return 404: not published. The Python package is `tessera-rl`
  `0.1.0`, built with maturin from `crates/tessera-rl-py` (`pyproject.toml:4`, `pyproject.toml:22`).
- Latest commit on remote `main` (GitHub API): `61b00546f9ecaf126257797e789b3df90737aee7`,
  2026-11-01T18:16:49Z, "feat(core): Sequential and Mixed turn structures with an engine-maintained
  acting mask (P2-M1a) (#31)". The clone's head `547d989` is its parent. After this inventory was
  written, `#32` ("feat(bench): gungraun benches for the masked step and the Sequential turn check",
  branch `feat/m1a-gungraun-turns`) merged at 2026-11-01T18:27Z, moving remote `main` to `c4d6491`.

## 3. Public API and key types

Core (`crates/tessera-rl-core`):

- `Environment` (`crates/tessera-rl-core/src/env.rs:40`): associated types `State: EnvState`,
  `Config: EnvConfig`, `Obs`, `Action`, `Header: RecordLayout`; constants `MAX_AGENTS`, `TIER`,
  `PERFECT_INFORMATION`. All functions are associated (no `&self`) and infallible (`env.rs:38`):
  - `observation_space(cfg) -> Result<Space, SpaceError>` (`env.rs:67`)
  - `action_space(cfg) -> Result<Space, SpaceError>` (`env.rs:74`)
  - `initial_agents(cfg) -> usize` (`env.rs:82`)
  - `reset(cfg, rng: &mut StepRng, state: &mut State)` (`env.rs:89`)
  - `step(cfg, state, actions: &Actions<Action>, rng: &mut StepRng, out: &mut StepOut)`
    (`env.rs:92`)
  - `observe(cfg, state, agent: AgentSlot, rng: &mut ObsRng, out: &mut ObsWriter<Obs>)`
    (`env.rs:101`)
  - On remote `main` (`61b0054`, read via API): `const TURNS: TurnStructure = Simultaneous` and `fn
    acting(cfg, state, agent) -> bool`, with `TurnStructure::{Simultaneous, Sequential, Mixed}` in
    `agent.rs`.
- Capability traits: `ActionMask` (`env.rs:112`), `ImperfectInformation` (`env.rs:131`),
  `Determinize` (`env.rs:141`), `Render` (placeholder, `env.rs:154`), `Heuristic` (scripted
  policies, `env.rs:157`), `EnvAssets` (`env.rs:169`), `Validate` (`env.rs:175`).
- `EnvState`: `#[repr(C)]`, padding-free, `Copy`, canonical encoding (`env.rs:17`). Heap types are
  rejected by the derive ("use `Pool<T, CAP>` or an array",
  `crates/tessera-rl-macros/tests/ui/fail/vec_field.stderr:1`). Variable-size data uses `Pool<T,
  CAP>` (`crates/tessera-rl-core/src/pool.rs:24`).
- Spaces: `Space::{Discrete, MultiDiscrete, MultiBinary, Box, Dict, Tuple, Set}`
  (`crates/tessera-rl-core/src/space/definition.rs:18`), max depth 4 (`definition.rs:9`); no `Text`,
  `Graph`, `Sequence` (`definition.rs:15`).
- I/O views: `Actions` with per agent `discrete(agent, head) -> Option<i32>` and
  `continuous(agent, head) -> Option<f32>` (`crates/tessera-rl-core/src/io.rs:17`, `io.rs:48`, `io.rs:55`); `ObsWriter`, `MaskWriter`,
  `ActionWriter`.
- `StepOut` (`crates/tessera-rl-core/src/step_out.rs:35`): per agent f32 rewards, `terminate_agent`,
  `truncate_agent`, `agent_died`, `agent_spawned`, `end_episode(EpisodeEnd)`.
- `AgentSlot(u16)` and `Tier::{CrossPlatform, SamePlatform}`
  (`crates/tessera-rl-core/src/agent.rs:11`, `agent.rs:38`).
- Derives: `EnvState`, `StateEnum`, `EnvConfig`, `Observation`
  (`crates/tessera-rl-macros/src/lib.rs`).

Numerics (`crates/tessera-rl-num`): Philox based `StepRng`/`ObsRng`
(`crates/tessera-rl-num/src/rng.rs:93`, `rng.rs:116`), `Fx32`/`Fx64` fixed point
(`crates/tessera-rl-num/src/lib.rs:21`), frozen math and a floating-point scope guard (`lib.rs:24`).

Engine, the vectorised env (`crates/tessera-rl-engine`):

- `EnvPool<E, M = NoMasks>` (`pool.rs:88`): `new` (`pool.rs:132`), `with_masks` (`pool.rs:153`),
  `with_workers(SyncOptions)` for persistent worker threads (`pool.rs:272`), `reset_all(Reseed)`
  (`pool.rs:487`), `reset(ids, Reseed)` (`pool.rs:550`), `step(ActionInput)` (`pool.rs:697`).
- `PoolOptions` (`crates/tessera-rl-engine/src/options.rs:37`): `num_envs`, `seed` (instance i gets
  `seed + i`, `options.rs:41`), `chunk_size`, `max_episode_steps` (`options.rs:45`), `auto_reset`, `illegal_action`,
  `mask_budget_bytes`. `AutoReset::{NextStep, SameStep, Disabled}` (`options.rs:17`).
- Snapshot API (`crates/tessera-rl-engine/src/snapshot.rs`): `snapshot` (`:67`), `state_hash`
  (`:102`), `restore` (`:115`), `fork` (`:153`), `fork_branched` (`:175`), `import` of untrusted
  records (`:386`).
- `ActionInput { discrete: &[i32], continuous: &[f32] }`, row-major `[N, A, heads]`
  (`crates/tessera-rl-engine/src/validate.rs:14`).

Wrappers and algorithms: no Rust wrapper layer found. No RL algorithm in the library; PPO exists
only as a test tool in Python (`tools/reference_training.py`, `tools/learning_test.py`). Reference
envs: `CartPole` (single agent) and `Tag` (2 to 8 agents, simultaneous, masked) (`tag/mod.rs:180`).

PyO3 bindings and Python API:

- `pyo3 = 0.30`, `abi3-py311`, used without PyO3 macros; every entry goes through a thunk table
  (ADR-0041) (`Cargo.toml:56`).
- `tessera_rl.make(env_id, num_envs, seed, outputs, **kwargs) -> Env`
  (`python/tessera_rl/_env.py:233`); `Env.reset`, `Env.step` (one int per agent row, shape
  `(num_envs, agents)`, `_env.py:85`), `snapshot`, `import_record`, `fork` (`_env.py:127-137`).
  The binding rejects every action space except a single `Space::Discrete`
  (`crates/tessera-rl-py/src/env.rs:198-203`, "action spaces other than Discrete are not exposed
  yet"), so `MultiDiscrete`, `Dict` and `Box` actions are unreachable from Python. The Python
  snapshot surface has no `restore`, `state_hash` or `fork_branched`; those are Rust only. `Step`
  holds per agent arrays `(num_envs, agents, ...)` (`_env.py:38`). Borrowed zero-copy outputs via
  the buffer protocol and DLPack (`_env.py:1`).
- Gymnasium: `tessera_rl.gym` targets Gymnasium 1.x (`gymnasium>=1.4.0,<2`, `pyproject.toml:15`;
  test pin `1.4.0`). `TesseraVectorEnv(VectorEnv)` (`python/tessera_rl/gym.py:104`) and
  `TesseraEnv(gymnasium.Env)` (`gym.py:218`); single-agent only, `CartPole` only (`gym.py:61`);
  action space is a single `Discrete` (`gym.py:139`).
- PettingZoo adapter: referenced (`gym.py:88`) and pinned (`pettingzoo==1.27.0`, `pyproject.toml`)
  but not found in `python/`.
- PufferLib: feasibility record only (`compat/pufferlib/FEASIBILITY.md`).

## 4. Dependencies on related repos and reverse deps

- No dependency on OrderBook-rs, Option-Chain-OrderBook, Option-Chain-OrderBook-Backend,
  OptionChain-Simulator, market-maker-rs or OptionStratLib: confirmed by `Cargo.lock` (no matching
  package names) and the workspace dependency list (`Cargo.toml:40` to `Cargo.toml:67`).
- Reverse deps on crates.io: 0 for `tessera-rl`, `tessera-rl-core`, `tessera-rl-num`. Reverse deps
  among the related repos: not checked locally (out of scope for this read-only pass); none known.

## 5. Tests and gate state

Static counts at `547d989` (attributes, not executed):

| Area | Count |
| --- | --- |
| `#[test]` in `crates/tessera-rl-engine` | 118 |
| `#[test]` in `crates/tessera-rl-num` | 68 |
| `#[test]` in `crates/tessera-rl-core` | 63 |
| `#[test]` in `crates/tessera-rl-classic` | 55 |
| `#[test]` in `crates/tessera-rl-macros` (+ 29 trybuild fail cases) | 17 |
| `#[test]` in `crates/tessera-rl-py` | 14 |
| `#[test]` in `tools/connect4-ref` / `tools/spikes/layout` | 12 / 6 |
| `proptest!` blocks | 3 |
| Python `def test_` under `tests/` | 153 |

Also: golden files (`crates/tessera-rl-classic/tests/golden/`), 4 fuzz targets, loom, miri.
Remote `main` `61b0054` adds `crates/tessera-rl-engine/tests/turns.rs` and `turns_mixed.rs`.

Makefile gates: `pre-push` = `fmt-check clippy test doc readme-check compat-test py-entries
py-callouts py-test py-test-hooks`; `test` runs the workspace three times (all features, default,
release) (`Makefile`). Others: `deny`, `check-targets`, `gungraun`, `bench`, `gym-equivalence`,
`reference-training`, `learning-test`. No tests or `cargo check` were run (clone kept untouched).

Latest CI on `main` (`gh run list --branch main --limit 5`, 2026-11-01):

| Run | Workflow | Commit | Result |
| --- | --- | --- | --- |
| 41335797509 | CI | #31 P2-M1a | failure (checked after writing; was in progress) |
| 41335796556 | miri.yml | #31 | failure (0s, no jobs) |
| 41332604114 | CI | #30 P2-M0 | failure |
| 41332602955 | miri.yml | #30 | failure (0s, no jobs) |
| 41293526699 | CI | #29 B8 | failure |

Failed jobs in run 41332604114: `test (aarch64-unknown-linux-musl)` and `clippy and test
(macos-latest)` (both
`ffi::thunks::tests::test_thunk_non_ieee_nan_and_half_caller_is_canonicalized_and_restored`),
`clippy and test (windows-latest)` (`test_golden_bless_of_current_output_is_unchanged`), `gungraun`,
`msrv`, `readme`. Passing: fmt, docs, deny, loom, fuzz-check, python, windows-native-wait, ubuntu
x64 and arm, x86_64 musl, math differential. Run 41335797509 (#31) failed on msrv, aarch64 musl, gungraun, macOS,
Windows and readme as before, plus `clippy and test (ubuntu-24.04-arm)`; windows-native-wait passed. Over the
last 20 `main` runs: CI failed 8 times, miri failed 8 times; the
nightly Fuzz, Learning test and Reference training each succeeded once. The `main` gate is therefore
red at the time of writing.

## 6. Current phase

Phase 1a (commits `8738a83` to `35093c5`): numerics (RNG, fixed point, frozen math, FP guard), core
traits, spaces and canonical encoding, derives, engine (records, validation boundary, Inline and
Sync modes, auto-reset, poisoning, masks, snapshot/restore/fork, native wait backends), CartPole and
Tag, golden/continuation/reseed/edge suites, property tests and fuzzing, header-aware import
validation (ADR-0040).

Phase 1b (B1 to B8, `579807a` to `988b1a4`): conformance targets and Python tool env, `tessera_rl`
package, borrowed views and DLPack, Gymnasium vector adapter, CartPole equivalence with Gymnasium
over 100k states, benchmark harness, gungraun instruction-count gate, FP entry boundary on SysV,
AAPCS64 and Win64, plus PPO reference training and the nightly learning test.

Phase 2 (in progress): P2-M0 Connect Four reference tools (ADR-0042, `#30`,
`tools/connect4-ref/src/main.rs:3`); P2-M0(c) PufferLib feasibility
(`compat/pufferlib/FEASIBILITY.md:3`); P2-M1a Sequential and Mixed turn structures (`#31`, merged on
remote `main`); planned P2-M8 native PufferEnv adapter (`FEASIBILITY.md:5`); a planned `Determinize`
validated with Leduc (a forward-looking note in `crates/tessera-rl-classic/src/tag/mod.rs:410`, not
work in progress); render frame/scene types
(`env.rs:153`); persistent format fingerprint (`snapshot.rs:23`). The SPEC, ADRs and phase plan are
referenced by number but are not in the repository (`git ls-files` has no docs, spec, ADR or plan
files): not found.

Open PRs: `#21` "ci: run Linux x64 and macOS jobs on self-hosted runners" (2026-10-31). `#32`
was open during the inventory and has since merged (section 2). Open
issues: none listed.

**Xynthex must not interfere with phase 2**: no PRs, comments or
branch operations on tessera-rl while phase 2 work is active. Amended
by ADR 0016 section 11: the owner allows (2026-11-14) an issue on
tessera-rl when Xynthex needs something; a PR or branch is still not
made from Xynthex.

## 7. How an exchange env would plug in

- `impl Environment for XynthexEnv` with all associated functions static and infallible
  (`env.rs:38`). Errors are only possible in `Config::validate` and space construction.
- `State` as a single fixed-size `#[repr(C)]` plain-data struct: every book (1 spot, 4 to 5 futures,
  1 perp, 7 to 8 chains times strikes times two sides) needs fixed capacity via arrays or `Pool<T,
  CAP>`. No `Vec`, `HashMap`, `BTreeMap` or references. `Pool::insert` is O(CAP) (`pool.rs:14`).
  Snapshot copies `size_of::<Header>() + size_of::<State>()`
  (`crates/tessera-rl-engine/src/record.rs:74`), so state size drives snapshot and fork cost.
- Observation: `Obs` via the `Observation` derive, at most 16 leaves
  (`crates/tessera-rl-engine/src/layout.rs:11`); `Box` leaves per agent.
- Action: discrete `i32` heads and continuous `f32` heads per agent (`io.rs:17`). The engine accepts
  only `f32` `Box` action heads; `f64` and integer `Box` actions are rejected
  (`crates/tessera-rl-engine/src/layout.rs:69-80`), so price and size heads must be `f32` or
  discretised; order entry (side,
  product, strike, price tick, size, cancel) must be encoded as fixed heads. The Python binding
  passes no continuous heads (`crates/tessera-rl-py/src/env.rs:283`).
- Multi-agent: native, `MAX_AGENTS` slots with spawn and death (`step_out.rs:115`,
  `step_out.rs:126`); per agent rewards are f32.
- Turn model: at `547d989` there is no turn structure declaration; envs such as `Tag` step all agents
  simultaneously. On remote `main`, simultaneous is the declared default and `TurnStructure::Mixed`
  allows any subset of agents to act per state, including an empty subset for environment-driven
  steps; this is the closest match to an event-driven exchange with a deterministic clock.
- Clock and episodes: one `step` is one transition; there is no wall clock. Xynthex time must live
  in `State`. Truncation is `max_episode_steps` (`options.rs:45`, struct at `:37`); termination via
  `StepOut::end_episode`.
- Determinism and seeding: declare `Tier::CrossPlatform` or `SamePlatform` (`agent.rs:38`); draw
  randomness only from the provided `StepRng`/`ObsRng`; instance i seeds from `seed + i`; `Reseed`
  variants on reset (`pool.rs:46`). Integer ticks or `Fx64` make CrossPlatform feasible; f64 pricing
  (Black-Scholes greeks) would at most be SamePlatform unless it uses the frozen math in
  `tessera-rl-num`.
- Optional: `ActionMask` for illegal orders, `Heuristic` for scripted market makers and noise
  traders, `ImperfectInformation` for private inventories, `Validate` for imported records.

Parallel envs: yes, `EnvPool` batches `num_envs` instances, chunked, with optional persistent
workers (`pool.rs:272`). Instances are independent; there is no shared order book across instances.

Python path: env ids are hard coded. `tessera_rl.make` knows only `tessera/CartPole-v1` and
`tessera/Tag-v1` (`_env.py:243`); native makers live in `crates/tessera-rl-py/src/api.rs:101` and
`api.rs:118`; the crate is `publish = false`. A Xynthex env cannot be registered from outside; it
needs a fork of `tessera-rl-py` or an upstream extension mechanism. Multi-agent envs are rejected by
the Gymnasium adapter (`gym.py:88`) and the PettingZoo adapter is not found, so a multi-agent
exchange is reachable from Python only through the native `tessera_rl.Env` API.

## 8. What Xynthex could reuse as is

- `tessera-rl-num`: Philox RNG streams, `Fx32`/`Fx64`, frozen math, FP scope guard, for a
  deterministic single clock.
- `tessera-rl-core` traits and derives for a fixed-capacity, hashable, canonically encoded exchange
  state (`StateHash`, `snapshot.rs:102`) that supports replay checks and golden tests.
- `EnvPool` snapshot, restore, fork and `fork_branched` for counterfactual rollouts and what-if
  hedging scenarios (Rust only; Python exposes only `snapshot`, `import_record` and `fork`).
- `Heuristic` as the hook for scripted agents (MM, delta hedger, arb, noise).
- Python borrowed outputs with DLPack for zero-copy observation batches.
- Test patterns: golden files, reseed and continuation suites, proptest, fuzzing of records and
  actions (`crates/tessera-rl-classic/tests/`, `fuzz/`).

## 9. Gaps for Xynthex

- No external env registration for Python; bindings compiled for two envs.
- No multi-agent Python adapter (PettingZoo not found); Gymnasium adapter is single-agent and single
  `Discrete` action.
- Python exposes only a single `Discrete` action head: no continuous, `MultiDiscrete` or `Dict`
  actions (`crates/tessera-rl-py/src/env.rs:198-203`).
- Engine `Box` actions are `f32` only (`layout.rs:69-80`): no `f64` or integer price/size heads.
- Heap-free state: order books with deep queues need fixed caps; queue priority with O(CAP) pool
  scans may be slow for large books.
- No shared world across instances: one instance is one exchange; a single exchange with many agents
  means one instance with large `MAX_AGENTS`.
- No event/time model beyond step count; no asynchronous order arrival inside a step besides what
  the env implements itself.
- `Render` is a placeholder (`env.rs:154`); nothing to feed a web frontend.
- Not published at a usable version (crates.io `0.0.1` only, PyPI none); `main` CI red; SPEC and
  ADRs not in the repo.

## 10. Suggested upstream issues

1. "Python registration API for third-party environments" (after phase 2): lets a downstream crate
   expose its `Environment` without forking `tessera-rl-py`.
2. "PettingZoo ParallelEnv adapter for multi-agent pools" (after phase 2; collides with P2 adapter
   work): needed for a multi-agent exchange.
3. "Expose all action spaces in the Python bindings (MultiDiscrete, Dict, Box)" (after phase 2):
   order entry needs product, side, price and size heads; today only a single `Discrete` passes
   (`crates/tessera-rl-py/src/env.rs:198-203`).
4. "Document state size and snapshot cost guidance for large fixed-capacity states": an exchange
   state is far larger than CartPole or Tag.
5. "Benchmark `Pool<T, CAP>` with CAP in the thousands": order book queues.
6. "Publish SPEC and ADRs; update README status": code cites them; `README.md:13` says phase 1a.
7. "Persistent snapshot format with fingerprint" (after phase 2): planned (`snapshot.rs:23`).
8. "Mixed turn structure example with environment-driven steps" (after phase 2; builds on P2-M1a): a
   reference for clock-driven, event-style envs.
9. "Render trait frame/scene types usable by a web frontend" (after phase 2; already planned there).
10. "Publish 0.1.0 crates and the PyPI wheel" (after phase 2): downstream projects need a versioned
    dependency instead of a git path.
11. "Accept f64 and integer `Box` action heads" (after phase 2): the engine rejects them today
    (`crates/tessera-rl-engine/src/layout.rs:69-80`); price ticks and order sizes are natural
    integer or f64 heads.
