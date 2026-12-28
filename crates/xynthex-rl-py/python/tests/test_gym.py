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


def test_check_env_execution():
    env = XynthexGymEnv(max_steps=6, env="execution", execution=("buy", 200))
    assert env.env_id == "xynthex/Execution1-v1"
    check_env(env, skip_render_check=True)
    env.close()


def test_an_execution_sweep_ends_the_episode():
    env = XynthexGymEnv(max_steps=6, env="execution", execution=("sell", 200))
    env.reset(seed=3)  # the live market
    obs, reward, terminated, truncated, info = env.step([1, 5, 0])
    assert terminated and not truncated and reward < 0.0
    assert obs[0] == 1.0 and info["remaining"] == 200 and info["commands"] == 1
    env.close()


def test_an_execution_order_belongs_to_its_environment():
    for bad in (
        {"env": "execution"},
        {"execution": ("buy", 1)},
        {"env": "execution", "execution": ("long", 1)},
        {"env": "execution", "execution": ("buy", 0)},
        {"env": "execution", "execution": ("buy", 1), "scenario": "jump-crash"},
    ):
        try:
            XynthexGymEnv(**bad)
        except (ValueError, RuntimeError):
            continue
        raise AssertionError(f"accepted {bad}")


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
