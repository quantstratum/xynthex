# xynthex-rl-py

Python bindings of the [Xynthex](https://github.com/quantstratum/xynthex)
lockstep RL environment: a deterministic synthetic multi-instrument
exchange (spot, dated futures, a perpetual swap and option chains on one
underlying) stepped by Python agents through the tessera-rl 0.3 host API.

0.1.0 is a lab release, with no API stability promise before 1.0.

```sh
pip install xynthex-rl-py                # the pool: xynthex_rl_py.Pool
pip install "xynthex-rl-py[gym]"         # Gymnasium wrapper
pip install "xynthex-rl-py[pettingzoo]"  # PettingZoo ParallelEnv
pip install "xynthex-rl-py[sb3]"         # Stable-Baselines3 VecEnv and trainer
```

Three environments, by `env`: `lockstep` (quoting a future with a perpetual
hedge), `options` (quoting option series over a library scenario) and
`execution`: working one large perpetual order inside a window, paid
against its arrival price.

```python
from xynthex_rl_py.gym import XynthexGymEnv

env = XynthexGymEnv(env="execution", execution=("buy", 2000), max_steps=60)
obs, _ = env.reset(seed=1)
# [kind, size, offset]: 1 is a market order, size 1 is 2.5 % of the parent.
obs, reward, terminated, truncated, info = env.step([1, 1, 0])
```

Wheels: CPython 3.12 or later (abi3), Linux x86_64 (manylinux_2_28) and
macOS arm64 (11.0 or later). Every episode writes a sealed run directory
whose tape hashes match the same actions sent from Rust.

MIT licensed; the third party notices of the compiled extension are in
the wheel's `.dist-info/licenses/THIRD-PARTY-NOTICES`.
