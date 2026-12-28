"""The Xynthex RL environment from Python (D2; DES-MARL 2; XM6-09a, 09b).

``Pool`` is the plain wrapper over the lockstep pool of ADR 0016 16.5; the
PettingZoo parallel view (``xynthex_rl_py.pz``), the Gymnasium single-agent
view (``xynthex_rl_py.gym``) and the SB3 ``VecEnv`` (``xynthex_rl_py.vec``,
which imports Stable-Baselines3) sit on it with no logic of their own.
"""

# ``ACTION_HEAD_COUNT`` is the heads of the lockstep ids only; the options
# ids have their own: use ``Pool.action_nvec``.
from ._common import AbortError
from ._native import (
    ACTION_HEAD_COUNT,
    EXECUTION1_ID,
    LOCKSTEP1_ID,
    LOCKSTEP2_ID,
    OPTIONS1_ID,
    OPTIONS2_ID,
    SCENARIOS,
    Pool,
    policy_hash,
    sealed,
)

__all__ = [
    "ACTION_HEAD_COUNT",
    "AbortError",
    "EXECUTION1_ID",
    "LOCKSTEP1_ID",
    "LOCKSTEP2_ID",
    "OPTIONS1_ID",
    "OPTIONS2_ID",
    "SCENARIOS",
    "Pool",
    "policy_hash",
    "sealed",
]
