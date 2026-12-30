//! The Xynthex SBE edge (`docs/design/gateway.md` 13.4, 13.5; XM4-13).

/// The codecs generated from `schema/xynthex.xml` by `ironsbe-codegen`.
#[allow(
    missing_docs,
    unused,
    clippy::pedantic,
    clippy::nursery,
    clippy::complexity,
    clippy::perf,
    clippy::suspicious,
    clippy::single_match,
    clippy::manual_saturating_arithmetic
)]
pub mod codec {
    include!(concat!(env!("OUT_DIR"), "/xynthex_sbe.rs"));
}

pub mod encode;
pub mod fixp;
pub mod orders;
pub mod reader;
pub mod render;
pub mod server;
pub mod session;
mod unused;
pub mod values;
