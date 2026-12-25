//! Hash maps for keys that are small numbers, as most of a game's are: variables, objects, places in arrays
//! (IWannaOpen).
//!
//! The standard library's hash holds up against keys that were chosen to slow a map down. A game's own numbers don't
//! need that, and it was most of the work of looking up a variable.

use std::{
    collections::{HashMap, HashSet},
    hash::{BuildHasherDefault, Hasher},
};

pub type NumberMap<K, V> = HashMap<K, V, BuildHasherDefault<NumberHasher>>;
pub type NumberSet<K> = HashSet<K, BuildHasherDefault<NumberHasher>>;

/// Multiplies by a large odd number. That spreads small numbers over all bits, and different ones never get the same
/// hash.
#[derive(Clone, Copy, Default)]
pub struct NumberHasher(u64);

impl Hasher for NumberHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        bytes.iter().for_each(|&byte| self.write_u64(byte.into()));
    }

    fn write_u32(&mut self, number: u32) {
        self.write_u64(number.into());
    }

    fn write_u64(&mut self, number: u64) {
        self.0 = (self.0.rotate_left(5) ^ number).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    }

    fn write_usize(&mut self, number: usize) {
        self.write_u64(number as u64);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_every_number() {
        let mut map = NumberMap::default();
        for i in 0..100_000i32 {
            map.insert(i * 7 - 50_000, i);
        }
        assert_eq!(map.len(), 100_000);
        assert!((0..100_000).all(|i| map.get(&(i * 7 - 50_000)) == Some(&i)));
        let set: NumberSet<u32> = (0..32_000).map(|i| i * 32_000).collect();
        assert!((0..32_000).all(|i| set.contains(&(i * 32_000)) && !set.contains(&(i * 32_000 + 1))));
    }
}
