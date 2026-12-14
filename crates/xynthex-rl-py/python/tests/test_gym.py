"""XM6-09b, DES-MARL 9 item 2: Gymnasium ``check_env`` on the single-agent
view, which refuses two agents; a refused action is a refusal."""

from gymnasium.utils.env_checker import check_env

from xynthex_rl_py.gym import XynthexGymEnv


def test_check_env():
    env = XynthexGymEnv(max_steps=8)
    check_env(env, skip_render_check=True)
    env.close()


def test_check_env_options():
    env = XynthexGymEnv(max_steps=4, env="options", scenario="jump-crash")
    assert env.env_id == "xynthex/Options1-v1"
    check_env(env, skip_render_check=True)
    env.close()


def test_two_agents_are_refused():
    try:
        XynthexGymEnv(agents=2)
    except ValueError:
        return
    raise AssertionError("two agents accepted")


def test_a_refused_action_returns_normally():
    env = XynthexGymEnv(max_steps=4)
    env.reset(seed=3)
    _, _, _, _, info = env.step([1, 1, 0, 0, 0, 0, 0])
    assert "refused" in info, info
    env.close()
