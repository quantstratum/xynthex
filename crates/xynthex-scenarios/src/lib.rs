//! `xynthex-scenarios`: golden scenarios, the R-M2 scenario and the X-M2 exit gate harness.
//!
//! Test only: scenarios drive the core through the driver and compare tape
//! hashes.
//!
//! Built in X-M2 (`docs/plan/x-m2.md`); this crate is the workspace skeleton
//! of slice XM2-01.

pub mod account_carry;
pub mod activity;
pub mod baseline_run;
pub mod board;
pub mod depth;
pub mod desks;
mod flow;
pub mod library;
pub mod live;
pub mod live_actors;
pub mod lockstep;
pub mod lockstep_rfull;
pub mod noise;
pub mod observe;
pub mod presence;
mod replica;
pub mod rfull;
pub mod rm2;
pub mod rm4;
pub mod roster;
pub mod run_files;
pub mod seal_async;
pub mod serve;
pub mod stable;
pub mod takers;
mod tops;

/// Tape lines, one per input or output.
pub type Lines = Vec<String>;

/// FNV-1a over the lines, each ended by a newline: the test oracle's hash
/// of a stream, the same on every target.
#[must_use]
pub fn hash(lines: &[String]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for line in lines {
        for b in line.bytes().chain(std::iter::once(b'\n')) {
            let x = u128::from(h ^ u64::from(b)) * 0x0100_0000_01b3;
            h = u64::try_from(x & u128::from(u64::MAX)).unwrap_or(0);
        }
    }
    h
}
pub mod gate;
pub mod history_rebuild;
