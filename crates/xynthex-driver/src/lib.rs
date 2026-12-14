//! `xynthex-driver`: scheduler, clock modes, latency, random streams, fundamental process, agent hosting and feeds.
//!
//! Driver rules apply (CORE 2.4): the driver owns time, the clock modes and
//! the random streams, so the core bans (CORE 9 item 1) do not apply here.
//!
//! Built in X-M2 (`docs/plan/x-m2.md`). XM2-03 adds the [`scheduler`]:
//! the CORE 2.2 same-instant order, the event queue, the dispatch loop and
//! AFAP.

pub mod agent;
pub mod diag;
pub mod external;
pub mod feed;
pub mod fundamental;
pub mod lockstep;
pub mod scheduler;
pub mod session;
