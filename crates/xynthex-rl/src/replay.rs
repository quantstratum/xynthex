//! Recomputing from the tape (ADR 0016 section 9 tests 2 and 3): an
//! episode directory replays to its output hash, and its outputs, rebuilt
//! by applying its input tape to a fresh venue, give back each reward and
//! flag given to the trainer.

use crate::reward::{StepReward, TimedOutput, in_default, step_reward};
use rust_decimal::Decimal;
use std::path::Path;
use xynthex_core::venue::VenueInput;
use xynthex_scenarios::lockstep::reward_output;
use xynthex_scenarios::lockstep_rfull::rfull_reward_output;
use xynthex_scenarios::rm2::{self, Recorded};
use xynthex_scenarios::run_files::{self, ReplayedRun, RunFileError};
use xynthex_types::{AccountId, AgentId, Seq, SimTime};

/// Replays `dir` under AFAP (CORE 10.3), checking its output hash, and
/// returns the replay with every output and its instant.
///
/// # Errors
///
/// The replay's [`RunFileError`].
pub fn replay(dir: &Path) -> Result<(ReplayedRun, Vec<TimedOutput>), RunFileError> {
    let replayed = run_files::replay_run_dir(dir, &run_files::fingerprint_input())?;
    let outputs = outputs_of(&replayed.config, &replayed.recorded);
    Ok((replayed, outputs))
}

/// The outputs a reward reads ([`reward_output`]) of `recorded` applied in
/// order to a fresh venue of `cfg`.
#[must_use]
pub fn outputs_of(cfg: &rm2::Rm2Config, recorded: &[Recorded]) -> Vec<TimedOutput> {
    let (mut venue, mut clock) = rm2::external_venue(cfg, &[]);
    let mut out = Vec::new();
    for r in recorded {
        if matches!(r.input, VenueInput::Stop) {
            break;
        }
        if clock.set(r.key.t).is_err() {
            break;
        }
        out.extend(
            venue
                .apply(Seq(r.seq), r.key.t, &r.input)
                .into_iter()
                .filter(reward_output)
                .map(|o| (r.seq, r.key.t, o)),
        );
    }
    out
}

/// The reward of `agent` over `(from, to]` and the termination flag at
/// `to`, recomputed from `outputs`, for a run with the single controlled
/// `agent`: priced on its own account (a controlled agent's id is its
/// account's), whose `Default` is the flag. `refused` is the run's taped
/// refusals ([`ReplayedRun::refusals`], ADR 0016 section 15).
///
/// # Errors
///
/// As [`step_reward`].
pub fn recompute(
    outputs: &[TimedOutput],
    agent: AgentId,
    from: SimTime,
    to: SimTime,
    penalty: Decimal,
    refused: &[(AgentId, SimTime)],
) -> Result<(StepReward, bool), crate::reward::RewardError> {
    Ok((
        step_reward(
            outputs,
            AccountId(agent.0),
            agent,
            from,
            to,
            penalty,
            refused,
        )?,
        in_default(outputs, AccountId(agent.0), to),
    ))
}

/// [`recompute`] for `agent` of a run whose controlled agents trade
/// `accounts`, each controlled agent's id being its account's (ADR 0016
/// section 9 test 7): the flag is set when any of them is in `Default`.
///
/// # Errors
///
/// As [`step_reward`].
pub fn recompute_for(
    outputs: &[TimedOutput],
    agent: AgentId,
    accounts: &[AccountId],
    from: SimTime,
    to: SimTime,
    penalty: Decimal,
    refused: &[(AgentId, SimTime)],
) -> Result<(StepReward, bool), crate::reward::RewardError> {
    Ok((
        step_reward(
            outputs,
            AccountId(agent.0),
            agent,
            from,
            to,
            penalty,
            refused,
        )?,
        accounts.iter().any(|a| in_default(outputs, *a, to)),
    ))
}

/// [`recompute_for`] on the trading equity
/// ([`crate::reward::trading_step_reward`]): the options environment's
/// reward (XM6-10d), whose flag is also set when an account no longer
/// holds its endowment ([`crate::reward::endowment_traded`]).
///
/// # Errors
///
/// As [`crate::reward::trading_step_reward`].
pub fn recompute_trading_for(
    outputs: &[TimedOutput],
    agent: AgentId,
    accounts: &[AccountId],
    from: SimTime,
    to: SimTime,
    penalty: Decimal,
    refused: &[(AgentId, SimTime)],
) -> Result<(StepReward, bool), crate::reward::RewardError> {
    Ok((
        crate::reward::trading_step_reward(
            outputs,
            AccountId(agent.0),
            agent,
            from,
            to,
            penalty,
            refused,
        )?,
        accounts.iter().any(|a| {
            in_default(outputs, *a, to) || crate::reward::endowment_traded(outputs, *a, to)
        }),
    ))
}

/// [`replay`] for an R-FULL lockstep episode (XM6-23): replays `dir`,
/// checking its output hash, and returns the replay with the outputs a
/// reward reads ([`rfull_reward_output`]), each with its sequence and instant.
///
/// # Errors
///
/// The replay's [`RunFileError`].
pub fn replay_rfull(
    dir: &Path,
) -> Result<(run_files::ReplayedRFull, Vec<TimedOutput>), RunFileError> {
    let replayed = run_files::replay_rfull_dir(dir, &run_files::fingerprint_input())?;
    let recorded = run_files::read_unverified_inputs(dir)?;
    let accounts: Vec<AccountId> = replayed
        .config
        .controlled
        .as_ref()
        .map(|c| c.agents().into_iter().map(|(_, a)| a).collect())
        .unwrap_or_default();
    let (per_input, _) = xynthex_scenarios::rfull::replay_outputs(&replayed.config, &recorded)
        .map_err(RunFileError::Io)?;
    let outputs = recorded
        .iter()
        .zip(per_input)
        .take_while(|((_, _, input), _)| !matches!(input, VenueInput::Stop))
        .flat_map(|((seq, key, _), outs)| {
            outs.into_iter()
                .filter(|o| rfull_reward_output(o, &accounts))
                .map(|o| (*seq, key.t, o))
                .collect::<Vec<_>>()
        })
        .collect();
    Ok((replayed, outputs))
}
