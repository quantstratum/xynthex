//! SplitMix64 and the FNV-1a fold used to derive stream seeds (CORE 6.1).
//!
//! [`fnv1a_64`], [`mix64`] and [`SplitMix64`] are copied bit for bit from
//! fauxchange `ab0eb51` `src/rng.rs` (MIT, Copyright (c) 2026 Joaquin Bejar
//! Garcia), which is crate private there, so they are copied and not
//! depended on (ADR 0001). The stream derivation built on them is this
//! crate's own (see [`super`]).
//!
//! # Wrapping arithmetic
//!
//! CORE 2.4 rule 5 bans silent wrapping. FNV-1a and SplitMix64 are
//! arithmetic modulo 2^64 by definition: the `wrapping_*` calls here are the
//! algorithms' specified behaviour on hash and generator state, never on
//! money, quantities, sequence numbers or time. `scripts/wrapping-gate.sh`
//! allows them only in this file and in `xoshiro.rs`
//! (`scripts/wrapping-allowlist.txt`).

/// FNV-1a 64-bit offset basis.
const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;

/// FNV-1a 64-bit prime.
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// The SplitMix64 increment, `floor(2^64 / phi)` made odd.
const SPLITMIX_GAMMA: u64 = 0x9e37_79b9_7f4a_7c15;

/// FNV-1a 64-bit hash of `bytes`.
#[must_use]
pub fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash = FNV_OFFSET_BASIS;
    for &byte in bytes {
        hash ^= u64::from(byte);
        // Wrapping exception (module docs): FNV-1a is defined modulo 2^64.
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

/// The SplitMix64 finaliser: an avalanche mix of one `u64`.
#[must_use]
pub fn mix64(z: u64) -> u64 {
    // Wrapping exception (module docs): the finaliser is defined modulo 2^64.
    let z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    let z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// SplitMix64 (Steele, Lea and Flood), as in the reference `splitmix64.c`:
/// the state advances by the golden ratio increment and each output is
/// [`mix64`] of the state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    /// A generator whose first output mixes `state + gamma`.
    #[must_use]
    pub fn new(state: u64) -> Self {
        Self { state }
    }

    /// The next output.
    pub fn next_u64(&mut self) -> u64 {
        // Wrapping exception (module docs): the state advance is defined
        // modulo 2^64.
        self.state = self.state.wrapping_add(SPLITMIX_GAMMA);
        mix64(self.state)
    }
}
