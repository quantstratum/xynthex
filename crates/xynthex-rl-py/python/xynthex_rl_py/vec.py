"""The training ``VecEnv`` of DES-MARL 7.2 (N-PY1: Stable-Baselines3 PPO
with one policy shared by every controlled agent). Entry ``i * A + a`` is
slot ``a`` of pool instance ``i``; one ``step_wait`` is one pool step.
Imports Stable-Baselines3 (and torch): install the whole lock."""

from __future__ import annotations

import numpy as np
from stable_baselines3.common.callbacks import BaseCallback
from stable_baselines3.common.vec_env import VecEnv

from ._common import agent_info, observations, spaces
from ._native import Pool, policy_hash


def model_policy_hash(model) -> bytes:
    """The policy hash of a model's parameters (ADR 0016 section 7): every
    parameter of ``model.policy`` in its declared order, as ``float32``."""
    import torch

    with torch.no_grad():
        flat = [p.detach().to(torch.float32).reshape(-1).cpu() for p in model.policy.parameters()]
    values = torch.cat(flat).tolist() if flat else []
    return bytes(policy_hash(values))


class XynthexVecEnv(VecEnv):
    """A pool of role ``training``, ``NextStep``, seed ``pool_seed``, as an
    SB3 ``VecEnv`` of ``instances * agents`` entries (DES-MARL 7.2)."""

    def __init__(
        self,
        agents: int,
        max_steps: int,
        instances: int,
        pool_seed: int,
        episodes_per_instance: int,
        run_dir: str | None,
        training_ref: bytes,
        env: str = "lockstep",
        scenario: str | None = None,
        feedback: tuple[str, str] | None = None,
        execution: tuple[str, int] | None = None,
    ):
        if episodes_per_instance < 1:
            raise ValueError("episodes_per_instance must be at least 1")
        self._pool = Pool(
            agents, max_steps, instances, pool_seed, run_dir,
            role="training", training_ref=training_ref, next_step=True,
            env=env, scenario=scenario, feedback=feedback, execution=execution,
        )
        self._agents = agents
        self._instances = instances
        self.episodes_per_instance = episodes_per_instance
        #: Episodes each instance has started.
        self.started = [0] * instances
        #: Episodes that ended by an abort, per instance (reported apart).
        self.aborted = [0] * instances
        #: Aborts with no sealed run (ADR 0016 16.2, codes 3 and 4).
        self.aborted_unsealed = 0
        #: Episodes that ended ``Terminated`` (early, before ``max_steps``).
        self.terminated = 0
        #: The budget is spent: the callback stops the run.
        self.exhausted = False
        self._hash_set = False
        self._pending = [False] * instances
        self._actions = None
        self._last = None
        self.render_mode = None
        obs, act = spaces(self._pool)
        super().__init__(instances * agents, obs, act)

    def set_policy_hash(self, h: bytes) -> None:
        """Writes ``h`` for every controlled agent on the pool's board
        (ADR 0016 16.5); ``reset`` refuses until it has been called."""
        self._pool.set_policy([bytes(h)] * self._agents)
        self._hash_set = True

    def reset(self):
        if not self._hash_set:
            raise RuntimeError("set_policy_hash before the first reset (DES-MARL 7.2)")
        if self._last is not None:
            # SB3's later resets never reseed: the running episodes go on.
            return self._last
        out = self._pool.reset_all()
        self.started = [1] * self._instances
        for i in range(self._instances):
            if out["aborted"][i]:
                # The engine retries the reset at the next step: counted there.
                self.aborted[i] += 1
                self.aborted_unsealed += out["abort_code"][i] in (3, 4)
                self._pending[i] = True
                if self.started[i] >= self.episodes_per_instance:
                    self.exhausted = True
        self._last = observations(out, self._pool)
        return self._last

    def step_async(self, actions):
        if self.exhausted:
            raise RuntimeError("the episode budget is spent: no step after the stop (DES-MARL 7.2)")
        self._actions = np.asarray(actions, dtype=np.int64).reshape(self.num_envs, -1)

    def step_wait(self):
        rows = [int(v) for v in self._actions.reshape(-1)]
        out = self._pool.step(rows)
        obs = observations(out, self._pool)
        rewards = np.asarray(out["rewards"], dtype=np.float32)
        dones = np.zeros(self.num_envs, dtype=bool)
        infos = []
        for i in range(self._instances):
            if self._pending[i]:
                # The NextStep reset: its action was ignored.
                self._pending[i] = False
                self.started[i] += 1
            aborted = bool(out["aborted"][i])
            for a in range(self._agents):
                e = i * self._agents + a
                infos.append(agent_info(out, e, i))
                dones[e] = bool(out["terminated"][e]) or bool(out["truncated"][e])
            if dones[i * self._agents]:
                for a in range(self._agents):
                    e = i * self._agents + a
                    infos[e]["terminal_observation"] = obs[e]
                self._pending[i] = True
                if not aborted and bool(out["terminated"][i * self._agents]):
                    self.terminated += 1
                if aborted:
                    self.aborted[i] += 1
                    self.aborted_unsealed += out["abort_code"][i] in (3, 4)
                if self.started[i] >= self.episodes_per_instance:
                    self.exhausted = True
        self._last = obs
        return obs, rewards, dones, infos

    def close(self):
        """Ends the running episodes: each is sealed ``Abandoned``."""
        self._pool.close()

    def get_attr(self, attr_name, indices=None):
        return [getattr(self, attr_name) for _ in self._get_indices(indices)]

    def set_attr(self, attr_name, value, indices=None):
        raise AttributeError("the entries of a XynthexVecEnv have no attributes of their own")

    def env_method(self, method_name, *method_args, indices=None, **method_kwargs):
        raise AttributeError("the entries of a XynthexVecEnv have no methods of their own")

    def env_is_wrapped(self, wrapper_class, indices=None):
        return [False for _ in self._get_indices(indices)]


class XynthexCallback(BaseCallback):
    """Refreshes the policy hash at each rollout start and stops the run
    when the episode budget is spent (DES-MARL 7.2)."""

    def __init__(self, env: XynthexVecEnv):
        super().__init__()
        self._env = env

    def _on_rollout_start(self) -> None:
        self._env.set_policy_hash(model_policy_hash(self.model))

    def _on_step(self) -> bool:
        return not self._env.exhausted


__all__ = ["XynthexCallback", "XynthexVecEnv", "model_policy_hash"]
