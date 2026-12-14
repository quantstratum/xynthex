"""The multi agent training run of XM6-11 (DES-MARL 7): N-PY1, the released
Stable-Baselines3 ``PPO`` at the version of the lock, one ``MlpPolicy``
shared by the ``A = 2`` controlled agents (independent PPO with parameter
sharing) over the ``XynthexVecEnv`` of DES-MARL 7.2, on a library row of
the options environment (the live process, ADR 0017). The trainer is
``External``: its evidence is the replay of its tapes only (D4).

    python -m xynthex_rl_py.train <spec.json> <work-dir> --xynthex <bin>
        --registry <dir> --store <dir> --lock <requirements.lock>
        [--packages <pip-report.json>] [--wheel <wheel.json>]

The package records default to the ``install-report.json`` and
``wheel.json`` that ``PY_FULL=1 make python-check`` writes into this
interpreter's venv (``sys.prefix``); records from elsewhere are refused.

1. The block: the spec with the package records added (the four runtime
   packages from the ``pip install --report`` of the lock, and this
   package's version, commit and wheel SHA-256 that ``make python-check``
   records), built and validated by ``xynthex train block`` before the
   first episode; its ``training_ref`` goes into every manifest.
2. Training: ``torch.set_num_threads(1)``, the SB3 and torch seed
   ``pool_seed`` (the declared rule), the initial policy hash set before
   the first reset, ``learn`` until the episode budget stops it
   (DES-MARL 7.2), ``close()`` sealing the running episodes ``Abandoned``.
3. Evaluation (DES-MARL 7.3): ``Control`` (the initial parameters) and
   ``Trained`` (the final ones) on ``E``, ``NoiseFloor`` (the initial
   ones) on ``E'``, sampled with a generator seeded by ``s`` (trainer
   ``/2``), one ``reset(seed=s)`` per seed.
4. ``result.json`` (policy hashes, unsealed aborts, the training log and
   the wall time), then ``xynthex train record``: every sealed run added
   and the training record added with ``add-training``.
"""

from __future__ import annotations

import argparse
import copy
import importlib.metadata
import json
import os
import platform
import shutil
import subprocess
import sys
import time
from pathlib import Path

#: The runtime packages a format 2 block declares from the lock
#: (``xynthex-rl-py`` is added from the wheel record).
LOCKED = ("gymnasium", "pettingzoo", "stable-baselines3", "torch")

#: Abort codes with no sealed run (ADR 0016 16.2).
UNSEALED = (3, 4)


def lock_hashes(lock_path: str) -> dict[str, tuple[str, set[str]]]:
    """``name -> (version, sha256 set)`` of a hash pinned lock."""
    out: dict[str, tuple[str, set[str]]] = {}
    name = None
    for line in Path(lock_path).read_text().splitlines():
        if line and line[0].isalpha():
            spec = line.split(";")[0].split("\\")[0].strip()
            name, _, version = spec.partition("==")
            name = name.strip().lower()
            out[name] = (version.strip(), set())
        elif name and "--hash=sha256:" in line:
            out[name][1].add(line.split("--hash=sha256:")[1].split()[0].rstrip("\\").strip())
    return out


def check_records(records: list[dict], lock_path: str) -> None:
    """Each record is what this interpreter runs (its installed version)
    and, for the locked packages, a ``(version, sha256)`` of the lock
    (DES-MARL 7.4: a package not in the lock fails)."""
    lock = lock_hashes(lock_path)
    for r in records:
        installed = importlib.metadata.version(r["name"])
        want = r["version"].split("+")[0] if r["name"] == "xynthex-rl-py" else r["version"]
        if installed != want:
            raise SystemExit(f"train: {r['name']} {installed} installed, {want} declared")
        if r["name"] in LOCKED:
            version, hashes = lock.get(r["name"], (None, set()))
            if version != r["version"] or r["sha256"] not in hashes:
                raise SystemExit(f"train: {r['name']} {r['version']} {r['sha256']} is not in {lock_path}")


def packages(report_path: str, wheel_path: str) -> list[dict]:
    """The package records of the block: name, version and the SHA-256 of
    the wheel pip installed (``--report``), and this package's version
    with its commit and the wheel built from the checkout."""
    report = json.loads(Path(report_path).read_text())
    found = {}
    for item in report.get("install", []):
        meta = item["metadata"]
        name = meta["name"].lower().replace("_", "-")
        if name in LOCKED:
            sha = item["download_info"]["archive_info"]["hashes"]["sha256"]
            found[name] = {"name": name, "version": meta["version"], "sha256": sha}
    missing = [n for n in LOCKED if n not in found]
    if missing:
        raise SystemExit(f"train: not in the install report: {missing}")
    wheel = json.loads(Path(wheel_path).read_text())
    if wheel["dirty"]:
        raise SystemExit("train: the wheel was built from a dirty checkout")
    found["xynthex-rl-py"] = {
        "name": "xynthex-rl-py",
        "version": f"{wheel['version']}+{wheel['commit']}",
        "sha256": wheel["sha256"],
    }
    return [found[n] for n in sorted(found)]


def feedback_of(spec: dict):
    f = spec.get("feedback")
    return None if f is None else (str(f["lambda"]), str(f["cap"]))


def xynthex(binary: str, *args: str) -> str:
    out = subprocess.run([binary, *args], check=False, capture_output=True, text=True)
    sys.stderr.write(out.stderr)
    if out.returncode != 0:
        raise SystemExit(f"train: xynthex {args[0]} {args[1]} failed ({out.returncode})")
    return out.stdout


def ppo_kwargs(ppo: dict) -> dict:
    """The SB3 arguments of the block's PPO parameters (exact decimals
    given to SB3 as the nearest ``float``)."""
    return {
        "learning_rate": float(ppo["learning_rate"]),
        "n_steps": int(ppo["n_steps"]),
        "batch_size": int(ppo["batch_size"]),
        "n_epochs": int(ppo["n_epochs"]),
        "gamma": float(ppo["gamma"]),
        "gae_lambda": float(ppo["gae_lambda"]),
        "clip_range": float(ppo["clip_range"]),
        "ent_coef": float(ppo["ent_coef"]),
        "vf_coef": float(ppo["vf_coef"]),
        "max_grad_norm": float(ppo["max_grad_norm"]),
        "policy_kwargs": {"net_arch": [int(n) for n in ppo["net_arch"]]},
    }


def sample(policy, obs, gen):
    """One action per row of ``obs``: a draw per head from the policy's
    categorical distribution with the generator ``gen`` (DES-MARL 7.3,
    trainer ``sb3-ppo-shared/2``), never the global generator."""
    import torch

    with torch.no_grad():
        t, _ = policy.obs_to_tensor(obs)
        heads = policy.get_distribution(t).distribution
        draws = [torch.multinomial(h.probs, 1, generator=gen).squeeze(1) for h in heads]
    return torch.stack(draws, dim=1).cpu().numpy()


def evaluate(model, params, h: bytes, role: str, seeds, spec, tref: bytes, run_dir: Path):
    """One episode per seed under ``role`` with ``params`` (DES-MARL 7.3);
    returns the per episode reward sums and the unsealed aborts."""
    import numpy as np
    import torch

    from .pz import AbortError, XynthexParallelEnv

    model.policy.load_state_dict(params)
    model.policy.set_training_mode(False)
    env = XynthexParallelEnv(
        agents=2, max_steps=int(spec["max_steps"]), seed=0, run_dir=str(run_dir), role=role,
        training_ref=tref, env="options", scenario=spec["scenario"], feedback=feedback_of(spec),
    )
    sums, unsealed = [], 0
    try:
        for s in seeds:
            env.set_policy_hash(h)
            try:
                obs, _ = env.reset(seed=int(s))
            except AbortError as e:
                unsealed += e.code in UNSEALED
                continue
            total = 0.0
            gen = torch.Generator().manual_seed(int(s))
            while env.agents:
                names = list(env.agents)
                act = sample(model.policy, np.stack([obs[a] for a in names]), gen)
                obs, rew, _, _, infos = env.step({a: act[k] for k, a in enumerate(names)})
                total += sum(rew.values())
                if any(i.get("aborted") and i.get("abort_code") in UNSEALED for i in infos.values()):
                    unsealed += 1
            sums.append(total)
    finally:
        env.close()
    return sums, unsealed


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(prog="python -m xynthex_rl_py.train")
    ap.add_argument("spec")
    ap.add_argument("work")
    ap.add_argument("--xynthex", required=True)
    ap.add_argument("--registry", required=True)
    ap.add_argument("--store", required=True)
    # The installed package has no lock: the checkout's, by path.
    ap.add_argument("--lock", required=True)
    ap.add_argument("--packages", default=str(Path(sys.prefix) / "install-report.json"))
    ap.add_argument("--wheel", default=str(Path(sys.prefix) / "wheel.json"))
    ap.add_argument("--any-records", action="store_true", help=argparse.SUPPRESS)
    a = ap.parse_args(argv)

    if not (Path(a.registry) / "FORMAT").is_file():
        raise SystemExit(f"train: {a.registry} is not an initialised registry")
    if not a.any_records:
        prefix = Path(sys.prefix).resolve()
        for f in (a.packages, a.wheel):
            if prefix not in Path(f).resolve().parents:
                raise SystemExit(f"train: {f} is not under this venv {prefix}")
    work = Path(a.work)
    if work.exists():
        raise SystemExit(f"train: {work} exists: every run starts in a new directory")
    spec = json.loads(Path(a.spec).read_text())
    spec["packages"] = packages(a.packages, a.wheel)
    if not a.any_records:
        check_records(spec["packages"], a.lock)
    wheel = json.loads(Path(a.wheel).read_text())
    work.mkdir(parents=True)
    try:
        (work / "spec.json").write_text(json.dumps(spec, indent=2, sort_keys=True) + "\n")
        out = xynthex(a.xynthex, "train", "block", str(work / "spec.json"), str(work))
    except SystemExit:
        # A refused block leaves no work directory: the retry starts clean.
        shutil.rmtree(work)
        raise
    lines = dict(line.split(" ", 1) for line in out.splitlines() if " " in line)
    tref = bytes.fromhex(lines["training_ref"].strip())
    if lines.get("build", "").split() != [wheel["commit"], "clean"]:
        shutil.rmtree(work)
        raise SystemExit(f"train: xynthex build {lines.get('build')!r}, wheel commit {wheel['commit']} clean")
    print(f"train: training_ref {tref.hex()}", flush=True)

    import torch
    from stable_baselines3 import PPO

    from .vec import XynthexCallback, XynthexVecEnv, model_policy_hash

    seed = int(spec["pool_seed"])
    torch.set_num_threads(1)
    torch.manual_seed(seed)
    instances, per = int(spec["instances"]), int(spec["episodes_per_instance"])
    max_steps = int(spec["max_steps"])
    env = XynthexVecEnv(
        agents=2, max_steps=max_steps, instances=instances, pool_seed=seed,
        episodes_per_instance=per, run_dir=str(work / "runs" / "training"), training_ref=tref,
        env="options", scenario=spec["scenario"], feedback=feedback_of(spec),
    )
    model = PPO("MlpPolicy", env, seed=seed, device="cpu", verbose=0, **ppo_kwargs(spec["ppo"]))
    initial = copy.deepcopy(model.policy.state_dict())
    h0 = model_policy_hash(model)
    env.set_policy_hash(h0)

    log = []

    class Log(XynthexCallback):
        """The stop of DES-MARL 7.2, and a log of each rollout's episodes."""

        def __init__(self, env):
            super().__init__(env)
            self._sum = [0.0] * env.num_envs
            self._done = []

        def _on_step(self) -> bool:
            for e, (r, d) in enumerate(zip(self.locals["rewards"], self.locals["dones"])):
                self._sum[e] += float(r)
                if d:
                    self._done.append(self._sum[e])
                    self._sum[e] = 0.0
            return super()._on_step()

        def _on_rollout_end(self) -> None:
            if self._done:
                log.append({
                    "episodes": sum(self._env.started),
                    "agent_episodes": len(self._done),
                    "mean_reward": sum(self._done) / len(self._done),
                })
                print(f"train: {log[-1]}", flush=True)
                self._done = []

    t0 = time.monotonic()
    load_start = os.getloadavg()
    bound = instances * 2 * per * (max_steps + 1)
    model.learn(total_timesteps=bound + 1, callback=Log(env))
    env.close()
    train_wall = time.monotonic() - t0
    if not env.exhausted:
        raise SystemExit("train: the run ended before its episode budget (DES-MARL 7.2)")
    h1 = model_policy_hash(model)
    final = copy.deepcopy(model.policy.state_dict())
    print(f"train: trained in {train_wall:.0f} s; started {sum(env.started)}, aborted {sum(env.aborted)}", flush=True)

    runs = work / "runs"
    control, u1 = evaluate(model, initial, h0, "control", spec["eval_seeds"], spec, tref, runs / "control")
    trained, u2 = evaluate(model, final, h1, "trained", spec["eval_seeds"], spec, tref, runs / "trained")
    noise, u3 = evaluate(model, initial, h0, "noise-floor", spec["noise_seeds"], spec, tref, runs / "noise-floor")
    wall = time.monotonic() - t0
    mean = lambda v: sum(v) / len(v) if v else None  # noqa: E731
    finished = sum(1 for n in env.started if n >= per)
    result = {
        # The episodes close() seals Abandoned (DES-MARL 7.2): they do not
        # count toward n_train.
        "abandoned_expected": instances - finished,
        "n_train": int(spec["n_train"]),
        "load": {"start": load_start, "end": os.getloadavg()},
        "machine": platform.machine(),
        "python": platform.python_version(),
        "policy_before": h0.hex(),
        "policy_after": h1.hex(),
        "aborted_unsealed": env.aborted_unsealed + u1 + u2 + u3,
        "started": sum(env.started),
        "terminated": env.terminated,
        "aborted": sum(env.aborted),
        "train_wall_s": round(train_wall, 1),
        "wall_s": round(wall, 1),
        "host": os.uname().nodename,
        "reward_sums": {"control": mean(control), "trained": mean(trained), "noise-floor": mean(noise)},
        "log": log,
    }
    (work / "result.json").write_text(json.dumps(result, indent=2, sort_keys=True) + "\n")
    print(f"train: reward sums {result['reward_sums']}; wall {wall:.0f} s", flush=True)
    args = ["train", "record", str(work), "--registry", a.registry, "--store", a.store]
    print(xynthex(a.xynthex, *args), end="", flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
