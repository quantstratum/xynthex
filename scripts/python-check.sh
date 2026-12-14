#!/bin/sh
# XM6-09a: the wheel of `xynthex-rl-py` built from this checkout, with the
# build backend from the hash pinned lock, and the Python parity episode
# run on it (the XM5-15 acceptance: the same tape hashes as the same
# action rows sent from Rust, `crates/xynthex-rl-py/tests/parity.rs`).
# XM6-09b: then the PettingZoo and Gymnasium tests on the runtime packages
# of the lock, and with `PY_FULL=1` the whole lock (Stable-Baselines3 and
# torch) and the `VecEnv` and trainer tests (`test_vec`, `test_train`).
# Prints the commit, whether the tree is clean, and the wheel's SHA-256,
# and writes them to `$VENV/wheel.json`; with `PY_FULL=1` also the pip
# install report `$VENV/install-report.json` (XM6-11: the package records
# of the training block). Starts by deleting `$VENV`: a long training run
# uses its own `PY_VENV`. Needs Python 3.12 or later with
# `venv` and network access to PyPI. Python 3.12 to 3.14 (the lock).
set -eu
PY="${PYTHON:-python3}"
VENV="${PY_VENV:-target/python-check}"
# 3.12 to 3.14: pettingzoo 1.27.0 of the lock requires Python below 3.15.
"$PY" -c 'import sys; sys.exit(not (3, 12) <= sys.version_info[:2] < (3, 15))' || { echo "python-check: $PY is not Python 3.12 to 3.14" >&2; exit 1; }
PKG=crates/xynthex-rl-py
rm -rf "$VENV"
"$PY" -m venv "$VENV"
# Entries of the lock, with their hashes: `pick <out> <name>...`.
pick() {
  out=$1; shift
  awk -v names=" $* " '/^[a-z]/ { n = $0; sub(/[=;[ ].*$/, "", n); on = index(names, " " n " ") > 0 } on' "$PKG/requirements.lock" > "$out"
  for n in "$@"; do
    grep -q "^$n==" "$out" || { echo "python-check: no $n in the lock" >&2; exit 1; }
  done
}
pick "$VENV/maturin.lock" maturin
"$VENV/bin/pip" install --quiet --require-hashes --no-deps -r "$VENV/maturin.lock"
"$VENV/bin/maturin" build --release --locked --quiet -i "$VENV/bin/python" -m "$PKG/Cargo.toml" --out "$VENV/wheels"
wheel=$(ls "$VENV"/wheels/xynthex_rl_py-*.whl)
"$VENV/bin/pip" install --quiet --no-deps "$wheel"
commit=$(git rev-parse HEAD)
status=$(git status --porcelain)
dirty=clean; [ -z "$status" ] || dirty=dirty
echo "python-check: commit $commit ($dirty)"
if command -v sha256sum >/dev/null; then sum=$(sha256sum "$wheel"); else sum=$(shasum -a 256 "$wheel"); fi
echo "python-check: wheel $(basename "$wheel") sha256 ${sum%% *}"
# The wheel record the trainer of XM6-11 declares in its block (DES-MARL 7.4).
version=$(basename "$wheel" | cut -d- -f2)
dirty_flag=false; [ "$dirty" = clean ] || dirty_flag=true
printf '{"version": "%s", "commit": "%s", "dirty": %s, "sha256": "%s"}\n' "$version" "$commit" "$dirty_flag" "${sum%% *}" > "$VENV/wheel.json"
# The wrappers' runtime packages (DES-MARL 2.2, 2.3), or the whole lock.
if [ "${PY_FULL:-}" = 1 ]; then
  # The install report holds each wheel's SHA-256: the trainer's package
  # records (DES-MARL 7.4).
  "$VENV/bin/pip" install --quiet --require-hashes --report "$VENV/install-report.json" -r "$PKG/requirements.lock"
  tests="test_pz test_gym test_vec test_train"
else
  pick "$VENV/runtime.lock" numpy gymnasium pettingzoo cloudpickle farama-notifications typing-extensions
  "$VENV/bin/pip" install --quiet --require-hashes --no-deps -r "$VENV/runtime.lock"
  tests="test_pz test_gym"
fi
# The package imports numpy, so the parity episode runs after the install.
"$VENV/bin/python" "$PKG/python/tests/test_parity.py"
"$VENV/bin/python" "$PKG/python/tests/run.py" $tests
