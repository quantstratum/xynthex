"""XM6-09a (XM5-15 acceptance) and XM6-10c: the action rows of each parity
fixture sent from Python through the wheel seal the tape hashes and
refusals that the same rows sent from Rust seal (``tests/parity.rs`` and
``tests/options_parity.rs`` check the Rust side against the same
fixtures): ``parity.json`` on ``xynthex/Lockstep1-v1``,
``options_parity.json`` on ``xynthex/Options2-v1``. Runs as a plain
script: ``python test_parity.py``.
"""

import json
import pathlib
import sys
import tempfile

import xynthex_rl_py as x

FIXTURES = pathlib.Path(__file__).resolve().parents[2] / "tests" / "fixtures"


def check(name: str) -> int:
    f = json.loads((FIXTURES / name).read_text())
    env = f.get("env", "lockstep")
    scenario = f.get("scenario")
    with tempfile.TemporaryDirectory() as root:
        pool = x.Pool(f["agents"], f["max_steps"], 1, f["seed"], root, env=env, scenario=scenario)
        pool.reset_all()
        last = len(f["actions"]) - 1
        for j, row in enumerate(f["actions"]):
            out = pool.step(row)
            assert out["truncated"] == [j == last] * f["agents"], (j, out["truncated"])
            assert out["aborted"] == [False], j
        pool.close()
        got = x.sealed(pathlib.Path(root) / "0" / "0")
    want = {
        "input_hash": f["input_hash"],
        "output_hash": f["output_hash"],
        "refusals": [tuple(p) for p in f["refusals"]],
    }
    got["refusals"] = [tuple(p) for p in got["refusals"]]
    if got != want:
        print(f"parity {name}: Python {got} != fixture {want}", file=sys.stderr)
        return 1
    print(f"parity {name}: Python seals the fixture hashes {got['input_hash']} {got['output_hash']}")
    return 0


def main() -> int:
    return max(check(n) for n in ("parity.json", "options_parity.json"))


def test_parity() -> None:
    assert main() == 0


if __name__ == "__main__":
    sys.exit(main())
