//! The lockstep hosts the environment runs over (XM6-22 remainder, XM6-23
//! part 2b): the R-M2 variant of `xynthex_scenarios::lockstep` and the
//! R-FULL host of `xynthex_scenarios::lockstep_rfull` (R-FULL, the R-M3
//! variants and the library scenarios). Both give the controlled agents the
//! same decisions and feed replicas; their reports differ, so each is
//! turned into a [`ViewReport`], the one form the account view reads.

use crate::reward::TimedOutput;
use std::path::Path;
use xynthex_driver::feed::Feed;
use xynthex_driver::lockstep::{Actions, Decision, DecisionDelivery, LockstepResults, Step};
use xynthex_scenarios::lockstep::{Decide, LockstepRm2, LockstepRm2Run};
use xynthex_scenarios::lockstep_rfull::{LockstepRFull, LockstepRFullRun};
use xynthex_scenarios::rfull::RFullConfig;
use xynthex_scenarios::rm2::Rm2Config;
use xynthex_scenarios::run_files;
use xynthex_tape::manifest::{Lockstep, LockstepEnd, Manifest};
use xynthex_types::{AccountId, AgentId, SimTime};

/// The scenario an environment runs: its base configuration, whose
/// controlled agents the environment sets.
// One per environment, never in a hot path.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone)]
pub enum Scenario {
    /// The R-M2 lockstep variant (XM5-14): agent 2 on the arbitrageur's
    /// account, agent 3 on the noise trader's with a second agent.
    Rm2(Rm2Config),
    /// R-FULL, an R-M3 variant or a library scenario (XM6-22): agents from
    /// id 41, each on its own account.
    RFull(RFullConfig),
}

pub use xynthex_agents::account::ViewReport;

/// A decision in the view's form.
pub type ViewDecision = Decision<Decide, ViewReport, Feed>;

fn convert<R>(d: Decision<Decide, R, Feed>) -> ViewDecision
where
    for<'a> ViewReport: From<&'a R>,
{
    Decision {
        t: d.t,
        agents: d
            .agents
            .into_iter()
            .map(|(agent, deliveries)| {
                (
                    agent,
                    deliveries
                        .into_iter()
                        .map(|dd| DecisionDelivery {
                            event: dd.event,
                            reports: dd.reports.iter().map(ViewReport::from).collect(),
                            feed: dd.feed,
                        })
                        .collect(),
                )
            })
            .collect(),
    }
}

/// The lockstep configuration of a scenario.
// One per environment, never in a hot path.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone)]
pub enum Config {
    /// R-M2.
    Rm2(LockstepRm2),
    /// R-FULL.
    RFull(LockstepRFull),
}

/// A running lockstep episode on either host.
pub enum Run {
    /// R-M2.
    Rm2(Box<LockstepRm2Run>),
    /// R-FULL.
    RFull(Box<LockstepRFullRun>),
}

fn err<E: std::fmt::Debug>(e: &E) -> String {
    format!("{e:?}")
}

impl Config {
    /// The controlled agents with their accounts, ascending.
    ///
    /// # Errors
    ///
    /// The scenario's error, as text.
    pub fn agents(&self) -> Result<Vec<(AgentId, AccountId)>, String> {
        match self {
            Self::Rm2(c) => c.agents().map_err(|e| err(&e)),
            Self::RFull(c) => c.agents().map_err(|e| err(&e)),
        }
    }

    /// The run limit `max_commands`.
    #[must_use]
    pub const fn max_commands(&self) -> u64 {
        match self {
            Self::Rm2(c) => c.max_commands.get(),
            Self::RFull(c) => c.max_commands.get(),
        }
    }

    /// Starts the episode of `seed`.
    ///
    /// # Errors
    ///
    /// The scenario's error, as text.
    pub fn start(&self, seed: u64) -> Result<Run, String> {
        Ok(match self {
            Self::Rm2(c) => Run::Rm2(Box::new(
                LockstepRm2Run::start(c, seed).map_err(|e| err(&e))?,
            )),
            Self::RFull(c) => Run::RFull(Box::new(
                LockstepRFullRun::start(c, seed).map_err(|e| err(&e))?,
            )),
        })
    }

    /// The seed free scenario hash every episode records.
    ///
    /// # Errors
    ///
    /// The run files' error, as text.
    pub fn scenario_hash(&self) -> Result<[u8; 32], String> {
        let input = run_files::fingerprint_input();
        match self {
            Self::Rm2(c) => {
                run_files::lockstep_scenario_hash(&c.config(0), c.max_commands.get(), input)
            }
            Self::RFull(c) => run_files::lockstep_rfull_scenario_hash(&c.config(0), input),
        }
        .map_err(|e| err(&e))
    }
}

impl Run {
    /// Runs to the next decision, or to the run's end.
    ///
    /// # Errors
    ///
    /// The lockstep error, as text.
    pub fn run_until_decision(&mut self) -> Result<Step<Decide, ViewReport, Feed>, String> {
        let map = |s| match s {
            Step::Decision(d) => Step::Decision(convert(d)),
            Step::Ended(r) => Step::Ended(r),
        };
        Ok(match self {
            Self::Rm2(r) => match r.run_until_decision().map_err(|e| err(&e))? {
                Step::Decision(d) => Step::Decision(convert(d)),
                Step::Ended(r) => Step::Ended(r),
            },
            Self::RFull(r) => map(r.run_until_decision().map_err(|e| err(&e))?),
        })
    }

    /// Submits the held decision's commands.
    ///
    /// # Errors
    ///
    /// The lockstep error, as text.
    pub fn submit(&mut self, actions: &Actions) -> Result<(), String> {
        match self {
            Self::Rm2(r) => r.submit(actions).map_err(|e| err(&e)),
            Self::RFull(r) => r.submit(actions).map_err(|e| err(&e)),
        }
    }

    /// Ends the run.
    ///
    /// # Errors
    ///
    /// The lockstep error, as text.
    pub fn end(&mut self, reason: LockstepEnd) -> Result<LockstepResults, String> {
        match self {
            Self::Rm2(r) => r.end(reason).map_err(|e| err(&e)),
            Self::RFull(r) => r.end(reason).map_err(|e| err(&e)),
        }
    }

    /// The outputs a reward reads, with their sequence and instant.
    #[must_use]
    pub fn outputs(&self) -> &[TimedOutput] {
        match self {
            Self::Rm2(r) => &r.tape().outputs,
            Self::RFull(r) => &r.tape().outputs,
        }
    }

    /// Writes the sealed episode of `config` and `seed` to `dir`.
    ///
    /// # Errors
    ///
    /// The run files' error, as text.
    pub fn write(
        &self,
        dir: &Path,
        config: &Config,
        seed: u64,
        group: Lockstep,
        refusals: &[(AgentId, SimTime)],
        results: &LockstepResults,
    ) -> Result<Manifest, String> {
        let outcome = results.lockstep.clone();
        let input = run_files::fingerprint_input();
        match (self, config) {
            (Self::Rm2(r), Config::Rm2(c)) => run_files::write_lockstep_run_refused(
                dir,
                &c.config(seed),
                &r.tape().tape,
                r.sealed_core()
                    .ok_or_else(|| "the run is not sealed".to_owned())?
                    .venue
                    .exchange()
                    .ledger()
                    .journal(),
                group,
                outcome,
                refusals,
                results.run.end,
                input,
            ),
            (Self::RFull(r), Config::RFull(c)) => run_files::write_rfull_lockstep_run(
                dir,
                &c.config(seed),
                r.tape(),
                group,
                outcome,
                refusals,
                results.run.end,
                input,
            ),
            _ => return Err("the run is not of the configuration's host".to_owned()),
        }
        .map_err(|e| err(&e))
    }
}
