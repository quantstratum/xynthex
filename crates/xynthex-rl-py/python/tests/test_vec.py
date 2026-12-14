"""XM6-09b, DES-MARL 7.2: the SB3 ``VecEnv`` (needs the whole lock). The
reset refuses until the policy hash is set; PPO with the callback stops on
the episode budget; every episode started is sealed."""

import pathlib
import tempfile

import numpy as np
from stable_baselines3 import PPO

import xynthex_rl_py as x
from xynthex_rl_py.vec import XynthexCallback, XynthexVecEnv, model_policy_hash


def make(root, instances=2, budget=2):
    return XynthexVecEnv(
        agents=2, max_steps=4, instances=instances, pool_seed=11,
        episodes_per_instance=budget, run_dir=root, training_ref=bytes(32),
    )


def test_reset_needs_the_policy_hash():
    with tempfile.TemporaryDirectory() as root:
        env = make(root)
        try:
            env.reset()
        except RuntimeError:
            pass
        else:
            raise AssertionError("reset without a policy hash")
        env.close()


def test_ppo_stops_on_the_budget():
    with tempfile.TemporaryDirectory() as root:
        env = make(root)
        assert env.num_envs == 4
        model = PPO("MlpPolicy", env, n_steps=8, batch_size=8, n_epochs=1, seed=0, device="cpu")
        env.set_policy_hash(model_policy_hash(model))
        model.learn(total_timesteps=10_000, callback=XynthexCallback(env))
        assert env.exhausted
        assert max(env.started) == 2 and min(env.started) >= 1
        assert sum(env.aborted) == 0
        env.close()
        runs = sorted(pathlib.Path(root).glob("*/*"))
        assert len(runs) == sum(env.started), (runs, env.started)
        for run in runs:
            x.sealed(run)


VALID = [1, 0, 0, 0, 0, 0, 0]


def test_no_step_after_the_budget():
    with tempfile.TemporaryDirectory() as root:
        env = make(root, budget=1)
        env.set_policy_hash(bytes(32))
        env.reset()
        acts = np.tile(VALID, (env.num_envs, 1))
        for _ in range(16):
            if env.exhausted:
                break
            env.step(acts)
        assert env.exhausted
        try:
            env.step_async(acts)
        except RuntimeError:
            pass
        else:
            raise AssertionError("a step after the budget accepted")
        env.close()


def test_close_mid_episode_seals():
    with tempfile.TemporaryDirectory() as root:
        env = make(root)
        env.set_policy_hash(bytes(32))
        env.reset()
        acts = np.tile(VALID, (env.num_envs, 1))
        for _ in range(2):
            env.step(acts)
        env.close()
        for i in range(2):
            x.sealed(pathlib.Path(root) / str(i) / "0")


def test_the_options_vec_env_steps_with_a_refused_row():
    with tempfile.TemporaryDirectory() as root:
        env = XynthexVecEnv(
            agents=2, max_steps=4, instances=1, pool_seed=11, episodes_per_instance=1,
            run_dir=root, training_ref=bytes(32), env="options", scenario="jump-crash",
        )
        env.set_policy_hash(bytes(32))
        obs = env.reset()
        assert obs.shape == (2, 274), obs.shape
        # Entry 0 hedges on an option slot (refused), entry 1 quotes.
        env.step_async(np.array([[4, 0, 0, 0, 0], [1, 0, 0, 0, 0]]))
        _, _, _, infos = env.step_wait()
        assert "refused" in infos[0] and "refused" not in infos[1], infos
        env.close()
