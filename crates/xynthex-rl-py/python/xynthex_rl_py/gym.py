"""The Gymnasium single-agent view (DES-MARL 2.3): ``xynthex/Lockstep1-v1``,
``xynthex/Options1-v1`` or, with ``env="execution"`` and
``execution=(side, lots)``, ``xynthex/Execution1-v1`` (ADR 0030) over the pool directly, not over the PettingZoo view. ``A >= 2`` is
refused: one policy per agent is the PettingZoo case."""

from __future__ import annotations

import gymnasium

from ._common import AbortError, ActingError, actions_row, agent_info, observations, spaces
from ._native import Pool


class XynthexGymEnv(gymnasium.Env):
    """One controlled agent as a ``gymnasium.Env``. Role ``none`` by default
    (DES-MARL 2.4)."""

    metadata = {"render_modes": []}

    def __init__(
        self,
        agents: int = 1,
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
        if agents != 1:
            raise ValueError(f"the Gymnasium view takes one agent, not {agents}: use the PettingZoo view")
        self._pool = Pool(
            1, max_steps, 1, seed, run_dir, role=role, training_ref=training_ref, next_step=False,
            env=env, scenario=scenario, feedback=feedback, execution=execution,
        )
        self.env_id = self._pool.env_id
        self.observation_space, self.action_space = spaces(self._pool)
        self.render_mode = None

    def set_policy_hash(self, h: bytes) -> None:
        """The agent's policy hash for the episodes the next resets start."""
        self._pool.set_policy([bytes(h)])

    def reset(self, *, seed=None, options=None):
        super().reset(seed=seed)
        out = self._pool.reset_all(None if seed is None else [int(seed)])
        if out["aborted"][0]:
            raise AbortError(out["abort_code"][0])
        if not out["acting"][0]:
            raise ActingError("the agent has no decision at b_0")
        return observations(out, self._pool)[0], {}

    def step(self, action):
        out = self._pool.step(actions_row(action, len(self._pool.action_nvec)))
        terminated = bool(out["terminated"][0])
        truncated = bool(out["truncated"][0])
        if not (terminated or truncated) and not out["acting"][0]:
            raise ActingError("the agent has no decision at this step")
        info = agent_info(out, 0, 0)
        return observations(out, self._pool)[0], float(out["rewards"][0]), terminated, truncated, info

    def close(self):
        self._pool.close()


__all__ = ["XynthexGymEnv"]
