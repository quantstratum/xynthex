//! `xynthex-rl`: the RL environment over the lockstep seam (ADR 0016; X-M5
//! slice XM5-14).
//!
//! - [`profile`]: the declared profile and its spaces, from the M4-01
//!   specification of market-maker-rs (ADR 0011), stated as `tessera-rl-core`
//!   spaces (`Space`, `DType`, `BoxBounds`, `AgentSlot` and `EpisodeEnd`;
//!   no tessera-rl `Environment`).
//! - [`account`]: the agent's view from its delivered reports, and the
//!   action mapping to core commands.
//! - [`reward`]: the reward and the termination flag, pure functions over
//!   the outputs.
//! - [`core_env`]: the common core of the environments, generic over the
//!   view and the mapping (XM6-10c).
//! - [`environment`]: `reset` and `step` over a lockstep run, of the R-M2
//!   variant or of R-FULL and the library scenarios (XM6-23).
//! - [`host`]: the two lockstep hosts behind one interface.
//! - [`options`]: the in process options mapping over a moving window of
//!   series slots (XM6-10 part 1).
//! - [`options_env`]: the options quoting agent's environment over that
//!   mapping (XM6-10 part 2).
//! - [`execution_env`]: the execution agent's environment, a parent order
//!   worked inside a window (ADR 0030).
//! - [`replay`]: the reward recomputed from a replayed tape.
//! - [`tessera`]: the environments as tessera-rl 0.3 host environments
//!   and their pools (ADR 0016 sections 16 and 19, XM6-07, XM6-10c).
//!
//! The environment is outside the core set. It never reads core state,
//! never runs during replay, and leaves admission to the core (ADR 0008):
//! an action inside the space is submitted as it is, and a refusal is a
//! taped rejection.

pub mod account;
pub mod core_env;
pub mod environment;
pub mod execution_env;
pub mod host;
pub mod options;
pub mod options_env;
pub mod profile;
pub mod replay;
pub mod reward;
pub mod tessera;
pub mod trainer;

pub use environment::{
    Action, AgentObservation, AgentStep, Env, EnvConfig, EnvError, Episode, Given, POLICY_DOMAIN,
    Reset, StepResult, UNMAPPED, decide_action, episode_seed, policy_hash,
};
pub use profile::{Profile, ProfileError, gate_profile, rfull_gate_profile};
