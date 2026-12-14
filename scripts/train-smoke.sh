#!/bin/sh
# XM6-11: the trainer end to end before a launch (macOS, the whole lock):
# the release `xynthex` of this checkout, `PY_FULL=1 make python-check`
# in its own venv, and a short run of the jump crash spec (2 instances,
# 6 episodes each, `n_train 1`) against a new registry and store. Prints
# the training record id, `registry verify`, the mean reward per agent
# episode and the rate of `Terminated` episodes. Usage:
#   PYTHON=<python 3.12 to 3.14> sh scripts/train-smoke.sh <out-dir>
# (out-dir must not exist; PYTHON is required, the lock needs below 3.15)
set -eu
: "${PYTHON:?train-smoke: set PYTHON to a Python 3.12 to 3.14 interpreter}"
OUT=$1
[ ! -e "$OUT" ] || { echo "train-smoke: $OUT exists" >&2; exit 1; }
mkdir -p "$OUT"
OUT=$(cd "$OUT" && pwd)
cargo build --release --locked -p xynthex-cli
PY_FULL=1 PYTHON="$PYTHON" PY_VENV="$OUT/venv" sh scripts/python-check.sh
X=target/release/xynthex
"$OUT/venv/bin/python" -c 'import json, sys
s = json.load(open("crates/xynthex-rl-py/specs/jump-crash.json"))
s.update(instances=2, episodes_per_instance=6, n_train=1)
json.dump(s, open(sys.argv[1], "w"))' "$OUT/spec.json"
"$X" registry init --registry "$OUT/registry"
"$OUT/venv/bin/python" -m xynthex_rl_py.train "$OUT/spec.json" "$OUT/work" \
  --xynthex "$X" --registry "$OUT/registry" --store "$OUT/store" \
  --lock crates/xynthex-rl-py/requirements.lock
"$X" registry verify --registry "$OUT/registry" --store "$OUT/store"
"$OUT/venv/bin/python" -c 'import json, sys
r = json.load(open(sys.argv[1]))
n = sum(l["agent_episodes"] for l in r["log"])
m = sum(l["mean_reward"] * l["agent_episodes"] for l in r["log"]) / n if n else None
print(f"train-smoke: mean reward per agent episode {m} over {n}")
t, st = r["terminated"], r["started"]
print(f"train-smoke: terminated {t} of {st} started")' "$OUT/work/result.json"
