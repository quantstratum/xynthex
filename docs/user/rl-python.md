# The RL environment from Python

`xynthex-rl-py` is the Python package of the Xynthex lockstep RL
environment: the simulation steps only when every controlled agent has
sent its action, so an episode is deterministic for a seed and its
actions.

```sh
pip install xynthex-rl-py
```

Python 3.12 or later, x86_64 Linux or aarch64 macOS.

## `Pool`

`Pool` is the plain wrapper over a pool of environments:

```python
import tempfile
import xynthex_rl_py as x

with tempfile.TemporaryDirectory() as root:
    pool = x.Pool(agents=2, max_steps=100, num_envs=1, seed=7, run_dir=root)
    pool.reset_all()
    out = pool.step(actions)  # num_envs * agents * len(pool.action_nvec) integers
    pool.close()
```

Keywords: `run_dir` (where each episode's sealed run is written),
`role`, `training_ref` (32 bytes), `env` (`"lockstep"`, the default, or
`"options"`), `scenario` (one of `x.SCENARIOS`; required with
`env="options"`, refused with `"lockstep"`) and `feedback` (a
`(lambda, cap)` pair of decimal strings, `"options"` only).
`pool.env_id` is the environment id, one of `x.LOCKSTEP1_ID`,
`x.LOCKSTEP2_ID`, `x.OPTIONS1_ID` and `x.OPTIONS2_ID`. The action heads
are `pool.action_nvec`; `step` takes one flat list, row major by
environment, agent and head, and returns a dict with `observations`,
`rewards`, `terminated`, `truncated`, `acting`, `aborted`, `abort_code`
and `info`.

`x.sealed(<episode dir>)` reads a sealed episode back and returns its
input and output hashes and its refusals, so an episode run from Python
can be checked against the same actions run from Rust.

## Views

- `xynthex_rl_py.gym`: a Gymnasium single agent view;
- `xynthex_rl_py.pz`: a PettingZoo parallel view;
- `xynthex_rl_py.vec`: a Stable-Baselines3 `VecEnv` (imports
  Stable-Baselines3).

Each view needs its library installed (the extras `gym`, `pettingzoo`
and `sb3`).

The views add no logic of their own. The environment's design is
[ADR 0016](../adr/0016-rl-environment.md) and
[`docs/design/marl.md`](../design/marl.md).

## Training and the registry

A training run writes every episode as a sealed run; `xynthex train
record <work-dir>` adds the episodes and the training record to the
registry ([registry.md](registry.md)). The benchmark built on these
records is [benchmark.md](benchmark.md).
