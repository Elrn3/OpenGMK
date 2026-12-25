//! Simple implementation of pseudo-random numbers with a Linear Congruential Generator (LCG) algorithm.
//!
//! The modulus is 32, the increment & multiplier are exposed in constants.

use serde::{Deserialize, Serialize};

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Random(i32, Option<Box<Well512>>);

/// Increment value in the LCG algorithm.
pub const INCREMENT: i32 = 1;

/// Multiplier value in the LCG algorithm.
pub const MULTIPLIER: i32 = 0x0808_8405;

/// Constant representing 1/2^32, used in distributing the seed onto a random float.
/// This is the f64 value represented in raw bits for maximum accuracy.
pub const INT_STEP: u64 = 0x3DF0_0000_0000_0000;

impl Random {
    /// Creates a new LCG with a random seed.
    #[inline]
    pub fn new() -> Self {
        Self(rand_int(), None)
    }

    /// IWannaOpen: GameMaker: Studio's generator. Its seed is 0 when the game starts.
    pub fn gms(seed: u32) -> Self {
        Self(seed as i32, Some(Box::new(Well512::new(seed))))
    }

    /// IWannaOpen: whether this is GameMaker: Studio's generator
    pub fn is_gms(&self) -> bool {
        self.1.is_some()
    }

    /// IWannaOpen: GameMaker: Studio's next 32 random bits
    pub fn next_u32(&mut self) -> u32 {
        match &mut self.1 {
            Some(well) => well.next(),
            None => {
                self.cycle();
                self.0 as u32
            },
        }
    }

    /// Creates a new LCG with a given seed.
    #[inline]
    pub const fn with_seed(seed: i32) -> Self {
        Self(seed, None)
    }

    /// Equivalent to GML random_get_seed().
    ///
    /// Returns the current LCG seed.
    #[inline]
    pub const fn seed(&self) -> i32 {
        self.0
    }

    /// Equivalent to random_set_seed(n).
    ///
    /// Sets the current LCG seed.
    #[inline]
    pub fn set_seed(&mut self, seed: i32) {
        self.0 = seed;
        if let Some(well) = &mut self.1 {
            **well = Well512::new(seed as u32);
        }
    }

    /// Implementation of GML randomize().
    ///
    /// Randomizes the LCG seed.
    #[inline]
    pub fn randomize(&mut self) {
        self.set_seed(rand_int());
    }

    /// Cycles the randomizer seed. This is done automatically every call to next/next_int.
    #[inline]
    pub fn cycle(&mut self) {
        self.0 = self.0.wrapping_mul(MULTIPLIER).wrapping_add(INCREMENT);
    }

    /// Equivalent to GML random(n).
    ///
    /// Returns a random float between 0 and n (exclusive).
    #[inline]
    pub fn next(&mut self, bound: f64) -> f64 {
        if let Some(well) = &mut self.1 {
            // IWannaOpen: one 32-bit value, as a fraction of 2^32
            return f64::from(well.next()) * f64::from_bits(INT_STEP) * bound
        }
        self.cycle(); // cycle seed
        (self.0 as u32 as f64) * f64::from_bits(INT_STEP) * bound
    }

    /// Equivalent to GML irandom(n).
    ///
    /// Returns a random integer between 0 and n (inclusive).
    ///
    /// The input needs to be cast to unsigned because of weird UB with negative integers.
    /// The output can still be signed, if the input was a signed number (but cast to unsigned).
    #[inline]
    pub fn next_int(&mut self, bound: u32) -> i32 {
        if self.1.is_some() {
            return self.gms_int(u64::from(bound) + 1) as i32
        }
        self.cycle(); // cycle seed
        let ls = (self.0 as u64) & 0xFFFF_FFFF;
        let lb = u64::from(bound.wrapping_add(1));
        ((ls.wrapping_mul(lb)) >> 32) as _
    }
}

impl Random {
    /// IWannaOpen: GameMaker: Studio's irandom: 63 bits from two values (the second one's low 31 bits on top), modulo
    /// the number of possible results
    pub fn gms_int(&mut self, count: u64) -> u64 {
        let low = u64::from(self.next_u32());
        let high = u64::from(self.next_u32() & 0x7fff_ffff);
        if count == 0 { 0 } else { (high << 32 | low) % count }
    }
}

// Makes a pseudorandom integer. Only used for seeding, such as in randomize().
fn rand_int() -> i32 {
    // TODO: Use uninit_array() and array_assume_init() when stabilized (will require v1.78.X+ tho)
    let mut bytes = std::mem::MaybeUninit::<[u8; 4]>::uninit();
    let _ = unsafe { getrandom::getrandom(&mut *bytes.as_mut_ptr()) };
    i32::from_le_bytes(unsafe { bytes.assume_init() })
}

// IWannaOpen: GameMaker: Studio's generator. It's WELL512a (Chris Lomont's public-domain version), and
// random_set_seed fills its 16 words from the seed the way the real runner does. This matches 240 values that
// GameMaker: Studio 1.4.1804 gave for ten seeds, and its irandom, random_range, choose and ds_list_shuffle results.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Well512 {
    state: [u32; 16],
    index: usize,
}

impl Well512 {
    pub fn new(seed: u32) -> Self {
        let mut s = seed as i32;
        let mut state = [0u32; 16];
        for word in state.iter_mut() {
            s = (s.wrapping_mul(214013).wrapping_add(2531011) >> 16) & 0x7fff_ffff;
            *word = s as u32;
        }
        Self { state, index: 0 }
    }

    pub fn next(&mut self) -> u32 {
        let i = self.index;
        let mut a = self.state[i];
        let mut c = self.state[(i + 13) & 15];
        let b = a ^ c ^ (a << 16) ^ (c << 15);
        c = self.state[(i + 9) & 15];
        c ^= c >> 11;
        a = b ^ c;
        self.state[i] = a;
        let d = a ^ ((a << 5) & 0xDA44_2D24);
        self.index = (i + 15) & 15;
        a = self.state[self.index];
        self.state[self.index] = a ^ b ^ d ^ (a << 2) ^ (b << 18) ^ (c << 28);
        self.state[self.index]
    }
}
