"""Shared by the wrappers of DES-MARL 2.2, 2.3 and 7.2: the spaces of a
pool and the step info of one agent. No logic of its own: everything that
decides is the Rust pool's (ADR 0016 16.5, 16.9)."""

from __future__ import annotations

import numpy as np

from ._native import Pool


class ActingError(RuntimeError):
    """The acting set of a batch is not every agent in ``agents``: a
    configuration fault, never a refusal (DES-MARL 2.2)."""


class AbortError(RuntimeError):
    """The reset aborted: a run fault with its abort code (ADR 0016 16.2),
    never a configuration fault."""

    def __init__(self, code: int):
        super().__init__(f"the reset aborted with code {code} (ADR 0016 16.2)")
        self.code = code


def spaces(pool: Pool):
    """The observation ``Box`` and the action ``MultiDiscrete`` of one
    agent (ADR 0016 sections 4 and 5)."""
    from gymnasium import spaces as s

    obs = s.Box(low=-1.0, high=1.0, shape=(pool.observation_len,), dtype=np.float32)
    act = s.MultiDiscrete(np.asarray(pool.action_nvec, dtype=np.int64))
    return obs, act


def observations(out: dict, pool: Pool) -> np.ndarray:
    """The observations of a call as ``[N * A, L]`` ``float32``."""
    return np.asarray(out["observations"], dtype=np.float32).reshape(-1, pool.observation_len)


def agent_info(out: dict, entry: int, instance: int) -> dict:
    """The info of one entry ``[N, A]``: the step info of the mapping
    (dropped commands, skipped hedge and quote sides) when the agent acted,
    ``refused`` with its reason when its action was refused, and the abort
    code when the instance aborted (ADR 0016 16.2)."""
    info: dict = {}
    step = out["info"][entry]
    if step is not None:
        info["dropped"] = step["dropped"]
        info["skipped_hedge"] = step["skipped_hedge"]
        info["skipped_quote"] = step["skipped_quote"]
        if step["refused"] is not None:
            info["refused"] = step["refused"]
        # The options mapping's own fields (``OptionsInfo``, XM6-10c).
        if step.get("options") is not None:
            info.update(step["options"])
        # The parent order's progress (ADR 0030).
        if step.get("execution") is not None:
            info.update(step["execution"])
    if out["aborted"][instance]:
        info["aborted"] = True
        info["abort_code"] = out["abort_code"][instance]
    return info


def actions_row(actions, nvec_len: int) -> list[int]:
    """One agent's heads as plain ints, checked for shape and integer dtype
    before anything is submitted; the range of each head is the engine's
    check (ADR 0016 section 15)."""
    arr = np.asarray(actions)
    if arr.shape != (nvec_len,) or not np.issubdtype(arr.dtype, np.integer):
        raise ValueError(f"an action is {nvec_len} integer heads, got shape {arr.shape} dtype {arr.dtype}")
    return [int(v) for v in arr]
