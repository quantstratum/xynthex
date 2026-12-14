"""XM6-11, DES-MARL 7: the trainer script (needs the whole lock). Its
package records from the install report and the wheel record, the PPO
arguments of the block, and a run end to end on a two episode budget
with a stub ``xynthex`` (the block's validation and the registry are the
Rust side's, tested there)."""

import json
import os
import pathlib
import stat
import tempfile

from xynthex_rl_py import train

SHA = "ab" * 32


def report(root: pathlib.Path, names) -> str:
    items = [
        {
            "metadata": {"name": n, "version": "1.0"},
            "download_info": {"archive_info": {"hashes": {"sha256": SHA}}},
        }
        for n in names
    ]
    p = root / "report.json"
    p.write_text(json.dumps({"install": items}))
    return str(p)


def wheel(root: pathlib.Path, dirty=False) -> str:
    p = root / "wheel.json"
    p.write_text(json.dumps({"version": "0.1.0", "commit": "c0", "dirty": dirty, "sha256": SHA}))
    return str(p)


def test_packages_from_the_report_and_the_wheel():
    with tempfile.TemporaryDirectory() as d:
        root = pathlib.Path(d)
        got = train.packages(report(root, ["torch", "Gymnasium", "pettingzoo", "stable_baselines3", "numpy"]), wheel(root))
        assert [p["name"] for p in got] == ["gymnasium", "pettingzoo", "stable-baselines3", "torch", "xynthex-rl-py"]
        assert got[-1]["version"] == "0.1.0+c0"


def test_packages_refuse_a_missing_package_or_a_dirty_wheel():
    with tempfile.TemporaryDirectory() as d:
        root = pathlib.Path(d)
        for args in ((report(root, ["torch"]), wheel(root)),
                     (report(root, list(train.LOCKED)), wheel(root, dirty=True))):
            try:
                train.packages(*args)
            except SystemExit:
                pass
            else:
                raise AssertionError(f"accepted {args}")


def test_the_installed_lock_matches_its_records():
    """The packages of this venv against the lock (needs the report that
    python-check writes into ``sys.prefix``)."""
    import sys
    prefix = pathlib.Path(sys.prefix)
    records = train.packages(str(prefix / "install-report.json"), str(prefix / "wheel.json"))
    lock = LOCK
    train.check_records(records, str(lock))
    bad = [dict(r, sha256="00" * 32) if r["name"] == "torch" else r for r in records]
    try:
        train.check_records(bad, str(lock))
    except SystemExit:
        pass
    else:
        raise AssertionError("a hash outside the lock accepted")


def test_the_evaluation_samples_with_its_own_seeded_generator():
    """DES-MARL 7.3 (trainer ``/2``): the same seed draws the same actions,
    whatever the global generator; another seed draws others; an untrained
    policy does not play one fixed action."""
    import gymnasium as gym
    import numpy as np
    import torch
    from stable_baselines3 import PPO

    class Env(gym.Env):
        observation_space = gym.spaces.Box(-1.0, 1.0, (3,), np.float32)
        action_space = gym.spaces.MultiDiscrete([6, 5, 4])

        def reset(self, seed=None, options=None):
            return np.zeros(3, np.float32), {}

        def step(self, action):
            return np.zeros(3, np.float32), 0.0, True, False, {}

    model = PPO("MlpPolicy", Env(), seed=1, device="cpu", n_steps=8, batch_size=8)
    obs = np.zeros((64, 3), np.float32)
    draw = lambda s: train.sample(model.policy, obs, torch.Generator().manual_seed(s))  # noqa: E731
    a = draw(7)
    torch.manual_seed(12345)
    assert (draw(7) == a).all()
    assert a.shape == (64, 3)
    assert not (draw(8) == a).all()
    assert len({tuple(r) for r in a}) > 1
    # Golden draws, the same on x86_64 and aarch64 with torch 2.15.0.
    g = torch.Generator().manual_seed(7)
    p = torch.full((2, 6), 1.0 / 6.0)
    assert [torch.multinomial(p, 1, generator=g).squeeze(1).tolist() for _ in range(4)] == [
        [1, 5], [4, 0], [4, 5], [1, 3]]


def test_ppo_arguments():
    kw = train.ppo_kwargs({"learning_rate": "0.0003", "n_steps": 64, "batch_size": 256, "n_epochs": 10,
                           "gamma": "0.99", "gae_lambda": "0.95", "clip_range": "0.2", "ent_coef": "0",
                           "vf_coef": "0.5", "max_grad_norm": "0.5", "net_arch": [64, 64]})
    assert kw["learning_rate"] == 0.0003 and kw["policy_kwargs"] == {"net_arch": [64, 64]}


# The checkout's lock (tests, python, the crate).
LOCK = pathlib.Path(__file__).resolve().parents[2] / "requirements.lock"

STUB = """#!/bin/sh
case "$2" in
  block) echo "training_ref 0101010101010101010101010101010101010101010101010101010101010101"; echo "build c0 clean" ;;
  record) echo "training record stub" ;;
esac
"""


def test_a_two_episode_run_end_to_end():
    with tempfile.TemporaryDirectory() as d:
        root = pathlib.Path(d)
        stub = root / "xynthex"
        stub.write_text(STUB)
        stub.chmod(stub.stat().st_mode | stat.S_IEXEC)
        spec = {"scenario": "jump-crash", "feedback": None, "max_steps": 4, "pool_seed": 5, "n_train": 1,
                "instances": 1, "episodes_per_instance": 2, "eval_seeds": [100], "noise_seeds": [200],
                "ppo": {"learning_rate": "0.0003", "n_steps": 4, "batch_size": 8, "n_epochs": 1,
                        "gamma": "0.99", "gae_lambda": "0.95", "clip_range": "0.2", "ent_coef": "0",
                        "vf_coef": "0.5", "max_grad_norm": "0.5", "net_arch": [8]}}
        (root / "spec.json").write_text(json.dumps(spec))
        work = root / "work"
        reg = root / "reg"
        reg.mkdir()
        (reg / "FORMAT").write_text("")
        common = ["--xynthex", str(stub), "--registry", str(reg), "--store", str(root / "store"), "--lock", str(LOCK),
                  "--packages", report(root, train.LOCKED), "--wheel", wheel(root)]
        # Records from outside this venv are refused.
        try:
            train.main([str(root / "spec.json"), str(work), *common])
        except SystemExit:
            pass
        else:
            raise AssertionError("records outside the venv accepted")
        assert not work.exists()
        assert train.main([str(root / "spec.json"), str(work), *common, "--any-records"]) == 0
        result = json.loads((work / "result.json").read_text())
        assert result["started"] == 2 and result["aborted_unsealed"] == 0
        assert result["policy_before"] != result["policy_after"]
        roles = sorted(p.name for p in (work / "runs").iterdir())
        assert roles == ["control", "noise-floor", "trained", "training"], roles
        manifests = [p for p in (work / "runs").rglob("manifest.xm")]
        # Two training episodes, one per evaluation seed and role.
        assert len(manifests) == 5, manifests
        assert os.path.exists(work / "spec.json")
