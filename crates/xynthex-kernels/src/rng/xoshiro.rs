//! xoshiro256++ (Blackman and Vigna), as in the reference
//! `xoshiro256plusplus.c` (CORE 6.1).
//!
//! The `wrapping_add` calls are the algorithm's arithmetic modulo 2^64 on
//! generator state (see [`super::splitmix`]).

/// xoshiro256++ state: 32 bytes, trivial to snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Xoshiro256PlusPlus {
    s: [u64; 4],
}

/// The all-zero state, the one fixed point of the generator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZeroState;

impl Xoshiro256PlusPlus {
    /// A generator in `state`.
    ///
    /// # Errors
    ///
    /// [`ZeroState`] for the all-zero state, which never leaves zero.
    pub fn from_state(state: [u64; 4]) -> Result<Self, ZeroState> {
        if state == [0; 4] {
            return Err(ZeroState);
        }
        Ok(Self { s: state })
    }

    /// The current state, for a snapshot.
    #[must_use]
    pub fn state(&self) -> [u64; 4] {
        self.s
    }

    /// The next output.
    pub fn next_u64(&mut self) -> u64 {
        let s = &mut self.s;
        // Wrapping exception: xoshiro256++ is defined modulo 2^64.
        let result = s[0].wrapping_add(s[3]).rotate_left(23).wrapping_add(s[0]);
        let t = s[1] << 17;
        s[2] ^= s[0];
        s[3] ^= s[1];
        s[1] ^= s[2];
        s[0] ^= s[3];
        s[2] ^= t;
        s[3] = s[3].rotate_left(45);
        result
    }
}
