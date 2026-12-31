//! `xynthex-agents`: the X-M2 market maker and arbitrageur, and the X-M3
//! Poisson noise traders (XM3-14), linear market makers (XM3-15) and the
//! options market maker (XM3-16); the account side of a delivered view
//! (`account`), the order bookkeeping both mappings share (`orders`) and
//! the in process options mapping (`options`), moved here by XM6-17a so
//! that re-simulated runs can call them; and the in process baselines of
//! the reference benchmark (`baseline`, XM6-17b); and the live market's
//! signal takers (`signal_taker`: momentum and mean reversion), limit
//! order takers (`limit_taker`) and value agents (`value_taker`), and its
//! market makers of several books (`desk_mm`).
//!
//! Agent rules apply (CORE 2.4 rules 3 and 5, X-M2 plan section 5): no
//! wall clock, threads, random sources outside the agent's stream, or
//! hashed containers on an observable path. `clippy.toml` in this crate
//! bans them (CORE 9 item 1), so the agents keep the `CrossPlatform`
//! tier.
//!
//! Built in X-M2 (`docs/plan/x-m2.md`); this crate is the workspace skeleton
//! of slice XM2-01.

pub mod account;
pub mod arbitrageur;
pub mod baseline;
pub mod desk_mm;
pub mod limit_taker;
pub mod linear_mm;
pub mod market_maker;
pub mod noise_trader;
pub mod options;
pub mod options_mm;
pub mod orders;
pub mod relation_arb;
pub mod signal_taker;
pub mod value_taker;
