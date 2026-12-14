"""XM6-09b, DES-MARL 9 items 1 and 3: the PettingZoo parallel API test on
both ids, and a refused joint action from Python is a refusal."""

import pathlib
import tempfile

import numpy as np
from pettingzoo.test import parallel_api_test

import xynthex_rl_py as x
from xynthex_rl_py.pz import XynthexParallelEnv

#: A quote on the hedge instrument: inside the space, refused by the spec.
INVALID = [1, 1, 0, 0, 0, 0, 0]
#: The tightest symmetric quote on the quoted instrument.
VALID = [1, 0, 0, 0, 0, 0, 0]


def test_parallel_api_two_agents():
    env = XynthexParallelEnv(agents=2, max_steps=8)
    parallel_api_test(env, num_cycles=20)
    env.close()


def test_parallel_api_one_agent():
    env = XynthexParallelEnv(agents=1, max_steps=8)
    parallel_api_test(env, num_cycles=20)
    env.close()


#: XM6-10c: a quote on option slot 0 and a hedge on an option slot (refused).
OPTIONS_QUOTE = [1, 0, 0, 0, 0]
OPTIONS_REFUSED = [4, 0, 0, 0, 0]


def test_parallel_api_options_two_agents():
    env = XynthexParallelEnv(agents=2, max_steps=4, env="options", scenario="jump-crash")
    assert env.env_id == x.OPTIONS2_ID
    assert env.observation_space("agent_0").shape == (274,)
    parallel_api_test(env, num_cycles=10)
    env.close()


def test_parallel_api_options_one_agent():
    env = XynthexParallelEnv(agents=1, max_steps=4, env="options", scenario="vol-spike")
    assert env.env_id == x.OPTIONS1_ID
    parallel_api_test(env, num_cycles=10)
    env.close()


def test_options_info_and_a_refused_row():
    with tempfile.TemporaryDirectory() as root:
        env = XynthexParallelEnv(agents=2, max_steps=4, seed=4, run_dir=root, env="options", scenario="jump-crash")
        env.reset()
        for j in range(4):
            first = OPTIONS_REFUSED if j == 1 else OPTIONS_QUOTE
            _, _, _, _, infos = env.step({"agent_0": np.array(first), "agent_1": np.array(OPTIONS_QUOTE)})
            for a in ("agent_0", "agent_1"):
                assert "window_cancels" in infos[a] and "empty_slot" in infos[a], infos
            assert ("refused" in infos["agent_0"]) == (j == 1), infos
            if j == 1:
                assert infos["agent_0"]["commands"] == 0 and infos["agent_0"]["instrument"] is None, infos
            else:
                assert infos["agent_0"]["instrument"] is not None, infos
        env.close()
        assert len(x.sealed(pathlib.Path(root) / "0" / "0")["refusals"]) == 1


def test_the_selector_refuses_what_it_does_not_name():
    for kwargs in (
        {"env": "other"},
        {"env": "options"},
        {"env": "options", "scenario": "r-full"},
        {"scenario": "jump-crash"},
    ):
        try:
            XynthexParallelEnv(agents=1, max_steps=4, **kwargs)
        except ValueError:
            pass
        else:
            raise AssertionError(f"{kwargs} accepted")
    assert set(x.SCENARIOS) == {
        "jump-crash", "vol-spike", "funding-squeeze", "expiry-pinning", "liquidity-withdrawal"
    }
    env = XynthexParallelEnv(agents=2, max_steps=4, env="options", scenario="jump-crash", feedback=("0.00001", "0.01"))
    env.reset(seed=1)
    env.close()


def test_ids_and_names():
    env = XynthexParallelEnv(agents=2)
    assert env.env_id == x.LOCKSTEP2_ID
    assert env.possible_agents == ["agent_0", "agent_1"]
    env.close()
    one = XynthexParallelEnv(agents=1)
    assert one.env_id == x.LOCKSTEP1_ID
    one.close()


def refused_pair(root, refused):
    """One episode of 4 steps, seed 4, with agent ``refused`` refused at
    step 1; the refusals block of its run."""
    env = XynthexParallelEnv(agents=2, max_steps=4, seed=4, run_dir=root)
    env.reset()
    for j in range(4):
        acts = {a: np.array(INVALID if (j == 1 and a == refused) else VALID) for a in env.agents}
        _, _, _, _, infos = env.step(acts)
        if j == 1:
            assert "refused" in infos[refused], infos
    env.close()
    return x.sealed(pathlib.Path(root) / "0" / "0")["refusals"]


def test_a_refused_action_returns_normally_and_is_taped():
    with tempfile.TemporaryDirectory() as root:
        env = XynthexParallelEnv(agents=2, max_steps=4, seed=4, run_dir=root)
        env.reset()
        refused_seen = 0
        for j in range(4):
            acts = {"agent_0": np.array(INVALID if j == 1 else VALID), "agent_1": np.array(VALID)}
            _, rewards, term, trunc, infos = env.step(acts)
            if j == 1:
                assert "refused" in infos["agent_0"], infos
                assert "refused" not in infos["agent_1"], infos
                refused_seen += 1
            assert set(rewards) == {"agent_0", "agent_1"}
        assert refused_seen == 1
        assert all(trunc.values()) and env.agents == []
        env.close()
        record = x.sealed(pathlib.Path(root) / "0" / "0")
        assert len(record["refusals"]) == 1, record


def test_the_refusals_block_holds_the_pair():
    with tempfile.TemporaryDirectory() as r0, tempfile.TemporaryDirectory() as r1:
        p0 = refused_pair(r0, "agent_0")
        p1 = refused_pair(r1, "agent_1")
    assert len(p0) == 1 and len(p1) == 1, (p0, p1)
    assert p0[0][0] != p1[0][0], (p0, p1)
    assert p0[0][1] == p1[0][1], (p0, p1)


def test_a_step_without_live_agents_raises():
    env = XynthexParallelEnv(agents=2, max_steps=4)
    try:
        env.step({})
    except RuntimeError:
        pass
    else:
        raise AssertionError("step before reset accepted")
    env.close()


def test_an_evaluation_reset_needs_a_seed():
    env = XynthexParallelEnv(agents=2, max_steps=2, seed=5, role="trained", training_ref=bytes(32))
    try:
        env.reset(seed=3)
    except RuntimeError:
        pass
    else:
        raise AssertionError("evaluation reset without a policy hash")
    env.set_policy_hash(bytes(32))
    try:
        env.reset()
    except ValueError:
        pass
    else:
        raise AssertionError("unseeded evaluation reset accepted")
    env.reset(seed=3)
    env.close()


def test_an_abort_ends_truncated_not_terminated():
    with tempfile.TemporaryDirectory() as root:
        env = XynthexParallelEnv(agents=2, max_steps=1, run_dir=root)
        # A file where the instance's run directory goes, put there after
        # the pool is built (it refuses an existing one): the seal fails.
        (pathlib.Path(root) / "0").write_text("")
        env.reset(seed=1)
        _, _, term, trunc, infos = env.step({"agent_0": VALID, "agent_1": VALID})
        assert not any(term.values()), term
        assert all(trunc.values()), trunc
        for a in ("agent_0", "agent_1"):
            assert infos[a].get("aborted") is True and infos[a]["abort_code"] == 3, infos
        assert env.agents == []
        env.close()


def test_a_non_integer_action_raises_before_submit():
    env = XynthexParallelEnv(agents=2, max_steps=4)
    env.reset(seed=1)
    for bad in ([1.9, 0, 0, 0, 0, 0, 0], [[1, 0, 0, 0, 0, 0, 0]]):
        try:
            env.step({"agent_0": bad, "agent_1": VALID})
        except ValueError:
            pass
        else:
            raise AssertionError(f"{bad} accepted")
    env.close()


def test_a_missing_or_extra_key_raises_before_submit():
    env = XynthexParallelEnv(agents=2, max_steps=4)
    env.reset(seed=1)
    for bad in ({"agent_0": VALID}, {"agent_0": VALID, "agent_1": VALID, "agent_2": VALID}):
        try:
            env.step(bad)
        except ValueError:
            pass
        else:
            raise AssertionError(f"{sorted(bad)} accepted")
    # Nothing was submitted: a full step still runs.
    env.step({"agent_0": VALID, "agent_1": VALID})
    env.close()


def test_a_seeded_reset_repeats():
    with tempfile.TemporaryDirectory() as root:
        env = XynthexParallelEnv(agents=2, max_steps=4, run_dir=root)
        for s in (7, 7, 8):
            env.reset(seed=s)
            for _ in range(4):
                env.step({"agent_0": VALID, "agent_1": VALID})
        env.close()
        h = [x.sealed(pathlib.Path(root) / "0" / str(k))["input_hash"] for k in range(3)]
        assert h[0] == h[1] and h[0] != h[2], h
