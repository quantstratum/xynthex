//! BENCH-1 harness for Xynthex (`docs/design/core-sequencer.md` section 14).
//!
//! Workloads B1 (router plus books), B2 (scheduler) and B3 (tape). Every
//! workload is driven by a seeded [`rng::SplitMix64`], so two runs with the
//! same parameters issue the same operations in the same order. Only the
//! wall-clock measurements differ.

pub mod b1;
pub mod b2;
pub mod b3;
pub mod clock;
pub mod rng;
pub mod stats;

/// Default seed of every workload (`XYNT` in ASCII).
pub const DEFAULT_SEED: u64 = 0x5859_4e54;
