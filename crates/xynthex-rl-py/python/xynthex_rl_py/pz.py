"""The PettingZoo parallel view (D3; DES-MARL 2.2): one pool instance, its
controlled agents ``agent_<i>`` by slot, of either environment
(``env="lockstep"`` or ``env="options"`` with a library ``scenario`` and an
optional ``feedback`` term ``(lambda, cap)``)."""

from __future__ import annotations

from pettingzoo import ParallelEnv

from ._common import AbortError, ActingError, actions_row, agent_info, observations, spaces
from ._native import Pool


class XynthexParallelEnv(ParallelEnv):
    """``xynthex/Lockstep1-v1`` or ``xynthex/Options1-v1`` (one agent),
    ``xynthex/Lockstep2-v1`` or ``xynthex/Options2-v1`` (two), as a
    PettingZoo ``ParallelEnv``. Role ``none`` by default
    (DES-MARL 2.4); an evaluation role takes ``reset(seed=s)`` with the rule
    ``host-direct`` (DES-MARL 7.3)."""

    metadata = {"name": "xynthex_lockstep_v1", "render_modes": [], "is_parallelizable": True}

    def __init__(
        self,
        agents: int = 2,
        max_steps: int = 16,
        seed: int = 0,
        run_dir: str | None = None,
        role: str = "none",
        training_ref: bytes | None = None,
        env: str = "lockstep",
        scenario: str | None = None,
        feedback: tuple[str, str] | None = None,
        execution: tuple[str, int] | None = None,
    ):
        self._pool = Pool(
            agents, max_steps, 1, seed, run_dir, role=role, training_ref=training_ref, next_step=False,
            env=env, scenario=scenario, feedback=feedback, execution=execution,
        )
        self.env_id = self._pool.env_id
        self.possible_agents = [f"agent_{i}" for i in range(agents)]
        self.agents: list[str] = []
        self.render_mode = None
        self._obs_space, self._act_space = spaces(self._pool)

    def observation_space(self, agent):
        return self._obs_space

    def action_space(self, agent):
        return self._act_space

    def set_policy_hash(self, h: bytes) -> None:
        """The policy hash of every controlled agent for the episodes the
        next resets start (ADR 0016 16.5)."""
        self._pool.set_policy([bytes(h)] * len(self.possible_agents))

    def _check_acting(self, out: dict) -> None:
        if not all(out["acting"]):
            raise ActingError(f"acting {out['acting']}: not every agent in agents")

    def reset(self, seed=None, options=None):
        out = self._pool.reset_all(None if seed is None else [int(seed)])
        if out["aborted"][0]:
            self.agents = []
            raise AbortError(out["abort_code"][0])
        self.agents = list(self.possible_agents)
        self._check_acting(out)
        obs = observations(out, self._pool)
        return {a: obs[i] for i, a in enumerate(self.agents)}, {a: {} for a in self.agents}

    def step(self, actions):
        if not self.agents:
            raise RuntimeError("no live agent: call reset first")
        if set(actions) != set(self.agents):
            raise ValueError(f"one action per agent in {self.agents}, got {sorted(actions)}")
        n = len(self._pool.action_nvec)
        rows = [h for a in self.possible_agents for h in actions_row(actions[a], n)]
        out = self._pool.step(rows)
        obs = observations(out, self._pool)
        names = self.agents
        term = {a: bool(out["terminated"][i]) for i, a in enumerate(names)}
        trunc = {a: bool(out["truncated"][i]) for i, a in enumerate(names)}
        infos = {a: agent_info(out, i, 0) for i, a in enumerate(names)}
        rewards = {a: float(out["rewards"][i]) for i, a in enumerate(names)}
        observations_ = {a: obs[i] for i, a in enumerate(names)}
        if any(term.values()) or any(trunc.values()):
            self.agents = []
        else:
            self._check_acting(out)
        return observations_, rewards, term, trunc, infos

    def close(self):
        self._pool.close()


def parallel_env(**kwargs) -> XynthexParallelEnv:
    """A :class:`XynthexParallelEnv`."""
    return XynthexParallelEnv(**kwargs)


__all__ = ["AbortError", "ActingError", "XynthexParallelEnv", "parallel_env"]

