# Quick start

## Install

The `xynthex` binary:

```sh
cargo install xynthex-cli --locked
```

The Python RL environment (Python 3.12 or later):

```sh
pip install xynthex-rl-py
```

Supported targets: x86_64 Linux and aarch64 macOS. The wheels on PyPI
are `manylinux_2_28_x86_64` and `macosx_11_0_arm64`; there is no source
distribution.

## From a checkout

```sh
git clone https://github.com/quantstratum/xynthex xynthex
cd xynthex
cargo build --release --locked -p xynthex-cli --bin xynthex
```

The toolchain is pinned in `rust-toolchain.toml`. A binary built from a
git work tree records its commit; only such a binary can add runs to
the registry ([registry.md](registry.md)).

## Run a scenario

Run a library scenario with its fixed seed and write a sealed run
directory:

```sh
mkdir runs
xynthex record scenario jump-crash runs/jump-crash
```

The five library scenarios are `jump-crash`, `vol-spike`,
`funding-squeeze`, `expiry-pinning` and `liquidity-withdrawal`
([scenarios.md](scenarios.md)). Then replay it, and re-simulate it from
its manifest:

```sh
xynthex replay runs/jump-crash
xynthex resim runs/jump-crash
```

`replay` checks the recorded tapes against the core; `resim` runs the
simulation again and compares the hashes. Exit codes: 0 success, 1 a
refusal or a failed run, 2 bad usage, 3 a re-simulation that diverged.

## Verify the registry

From the root of a checkout (the registry is read from `registry/`;
elsewhere pass `--registry <dir>`):

```sh
xynthex registry verify --gate
```

## Next

- [scenarios.md](scenarios.md): scenario manifests and run directories
- [registry.md](registry.md): the registry and the reproduce floor
- [rl-python.md](rl-python.md): the RL environment from Python
- [benchmark.md](benchmark.md): the benchmark and its negative result
