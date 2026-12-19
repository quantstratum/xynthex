//! `xynthex-kernels`: float kernels on `libm`: the seeded random streams
//! and their distributions ([`rng`], CORE 6), the exchange Black-76 (`b76`,
//! CORE 8.5) and the fundamental GBM and jump kernel (CORE 8.4).
//!
//! Core rules apply (CORE 2.4) except the ban on binary floats: this is the
//! one gated crate where `f64` values and arithmetic are allowed, so the
//! float free core crates call it across a `Decimal` boundary (CORE 8.5).
//! Every transcendental goes through the pinned `libm` crate; `sqrt` and
//! the four basic operations are correctly rounded IEEE operations.
//! `clippy.toml` in this crate (the base file shared with
//! `xynthex-agents`) forbids the wall clock, threads, environment reads,
//! random sources, hashed containers and every `std` `f64`/`f32`
//! transcendental (CORE 9 item 1), and the `f64` grep gate covers it too.
//! Each kernel function needs a golden test on x86_64 Linux and aarch64
//! macOS (CORE 2.4 rule 5).
//!
//! Built in X-M2 by XM2-10 (`b76`) and XM2-14 (fundamental); this crate is
//! the skeleton added by the D3 amendment (`docs/plan/x-m2.md` section 7).

pub mod activity;
pub mod b76;
pub mod fundamental;
pub mod iv;
pub mod latency;
pub mod rng;
