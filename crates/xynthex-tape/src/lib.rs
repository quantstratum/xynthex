//! `xynthex-tape`: the input and output tapes, the index and the manifest
//! of a run (CORE 10.1, 10.2), and the checks of CORE 10.3 that need no
//! core. Executing the replay oracle belongs to XM2-18.
//!
//! - [`frame`]: `[len][kind][payload][crc32c]` frames;
//! - [`records`]: the input, output and checkpoint headers;
//! - [`writer`]: append before apply, 64 KiB staging, checkpoints, seal;
//! - [`manifest`]: the manifest, its hash and its JSON view;
//! - [`identity`]: the scenario hash and `RunId` (CORE 7.1);
//! - [`compat`]: format and core fingerprint checks;
//! - [`reader`]: ordered inputs and whole-run verification;
//! - [`run`]: the run directory and its atomic seal.
//!
//! Records are encoded with `xenc` (`xynthex_types::xenc`); hashes are
//! BLAKE3 over the concatenated frames of a file.
//!
//! Core rules apply (CORE 2.4): no wall clock, no thread scheduling, no
//! iteration over unordered containers, no randomness, checked integer
//! arithmetic, and `f64` transcendentals only through the pinned `libm`.
//! `clippy.toml` in this crate bans the wall clock, threads, random
//! sources and hashed containers (CORE 9 item 1), and the `f64` grep gate
//! (`scripts/f64-gate.sh`) rejects `std` transcendental calls.

// Float free crate (CORE 2.4 rule 5): clippy.toml bans the f64 and f32
// types by path; these lints catch arithmetic and comparisons on inferred
// floats, and scripts/float-literal-gate.sh rejects float literals.
#![forbid(clippy::float_arithmetic, clippy::float_cmp, clippy::float_cmp_const)]

pub mod compat;
pub mod diag;
pub mod error;
pub mod frame;
pub mod identity;
pub mod manifest;
pub mod reader;
pub mod records;
pub mod run;
pub mod writer;

pub use compat::Conformance;
pub use error::{Result, TapeError};
pub use manifest::Manifest;
pub use reader::{OutputCheck, Report};
pub use records::{Checkpoint, InputHeader, OutputHeader};
pub use writer::{OutputMode, TapeWriter};

/// Rust toolchain every run is built with, pinned in `rust-toolchain.toml`
/// (and in `bench/rust-toolchain.toml`). The run manifest (CORE 10.2)
/// records it, so a tape names the compiler that produced it.
pub const RUST_TOOLCHAIN: &str = "1.99.1";
