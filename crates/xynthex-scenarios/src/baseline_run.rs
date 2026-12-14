//! The in process baseline run (XM6-17b; DES-BENCH 4.1 and 10.1): the
//! lockstep R-FULL engine with its controlled slots taken by the baseline
//! agents of `xynthex_agents::baseline`, driven here decision by decision.
//!
//! So the baselines have the controlled agents' accounts, endowment,
//! decision timer, latency, `think`, delivered reports and feed replica,
//! and the same options mapping: DES-BENCH 4.1's shared items hold by
//! construction. Since `cfg.controlled` is set, feed 0 follows every listed
//! instrument and carries the public trades (XM6-17b0), as for the policy.
//! The run is deterministic and in process, so it is `CrossPlatform`: it is
//! written without a lockstep group, and re-simulated by
//! [`crate::run_files::resim_into`] through [`run`].

use crate::lockstep_rfull::{LockstepRFull, LockstepRFullRun};
use crate::rfull::{self, RFullConfig};
use std::num::NonZeroU64;
use xynthex_agents::account::ViewReport;
use xynthex_agents::baseline::{BaselineAgent, BaselineSpec};
use xynthex_agents::options::gate_config;
use xynthex_driver::lockstep::{LockstepResults, Step};
use xynthex_tape::manifest::LockstepEnd;
use xynthex_types::AgentId;

/// A finished baseline run: the engine, whose tape holds the recorded
/// inputs, and its results.
pub struct BaselineRun {
    /// The lockstep engine the baselines drove.
    pub run: LockstepRFullRun,
    /// Its results.
    pub results: LockstepResults,
    /// The baseline agents at the end, by slot.
    pub agents: Vec<(AgentId, BaselineAgent)>,
    /// The commands each slot submitted, by slot.
    pub commands: Vec<(AgentId, u64)>,
}

/// Runs `cfg`, whose baseline block names the baselines, to its end.
///
/// # Errors
///
/// A configuration without a baseline block or controlled slots, a
/// baseline or mapping refusal, and the engine's errors, as text.
pub fn run(cfg: &RFullConfig) -> Result<BaselineRun, String> {
    let b = cfg.baselines.as_ref().ok_or("no baseline block")?;
    cfg.controlled.as_ref().ok_or("no controlled slots")?;
    let spec = BaselineSpec::from_params(&b.roster, &b.params)?;
    let ls = LockstepRFull {
        base: cfg.clone(),
        max_commands: NonZeroU64::new(b.max_commands).ok_or("max_commands 0")?,
    };
    let listing: Vec<_> = rfull::initial_listing(cfg)
        .into_iter()
        .map(|(s, _)| s)
        .collect();
    // The profile's max_steps: the baselines act at b_0 .. b_(max_steps - 1)
    // and the run ends at b_(max_steps), as the environment truncates a
    // policy episode (DES-BENCH 4.1, cadence).
    let mapping =
        gate_config(b.max_steps, rfull::PERP, cfg.calendar.day.0).map_err(|e| e.to_string())?;
    let mut agents = Vec::new();
    for (agent, _) in ls.agents().map_err(|e| format!("{e:?}"))? {
        agents.push((
            agent,
            BaselineAgent::new(
                agent,
                spec.clone(),
                mapping.clone(),
                &listing,
                cfg.calendar.day,
            )?
            .with_initial(b.initial.clone()),
        ));
    }
    let mut sent: Vec<(AgentId, u64)> = agents.iter().map(|(a, _)| (*a, 0)).collect();
    let mut run = LockstepRFullRun::start(&ls, cfg.seed).map_err(|e| format!("{e:?}"))?;
    let mut decisions = 0_u64;
    let results = loop {
        match run.run_until_decision().map_err(|e| format!("{e:?}"))? {
            Step::Decision(_) if decisions == b.max_steps => {
                break run
                    .end(LockstepEnd::Truncated)
                    .map_err(|e| format!("{e:?}"))?;
            }
            Step::Decision(d) => {
                decisions += 1;
                let mut actions = Vec::new();
                for (agent, deliveries) in &d.agents {
                    let Some((_, a)) = agents.iter_mut().find(|(id, _)| id == agent) else {
                        return Err(format!("no baseline on {agent:?}"));
                    };
                    for delivery in deliveries {
                        for r in &delivery.reports {
                            a.absorb(&ViewReport::from(r));
                        }
                    }
                    let last = deliveries.len().saturating_sub(1);
                    let feed = &deliveries.get(last).ok_or("an empty decision")?.feed;
                    let info = a.decide(feed, d.t, b.max_commands)?;
                    if let Some((_, n)) = sent.iter_mut().find(|(id, _)| id == agent) {
                        *n += u64::try_from(info.commands.len()).unwrap_or(u64::MAX);
                    }
                    actions.push((*agent, vec![(last, info.commands)]));
                }
                run.submit(&actions).map_err(|e| format!("{e:?}"))?;
            }
            Step::Ended(results) => break results,
        }
    };
    Ok(BaselineRun {
        run,
        results,
        agents,
        commands: sent,
    })
}
