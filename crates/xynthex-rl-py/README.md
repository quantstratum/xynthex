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

Wheels: CPython 3.12 or later (abi3), Linux x86_64 (manylinux_2_28) and
macOS arm64 (11.0 or later). Every episode writes a sealed run directory
whose tape hashes match the same actions sent from Rust.

MIT licensed; the third party notices of the compiled extension are in
the wheel's `.dist-info/licenses/THIRD-PARTY-NOTICES`.
