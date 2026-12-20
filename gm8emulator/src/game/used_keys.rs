//! gm8player: the keys the game uses: those its objects have keyboard events for, and those its code has checked so
//! far. The Android front end offers them first when the player picks a key to press, so keys a game needs once or
//! twice (F2 to start again, Enter for the options) don't need buttons of their own.

use std::sync::atomic::{AtomicU64, Ordering};

static KEYS: [AtomicU64; 4] = [AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0)];

/// Notes that the game uses a key. vk_nokey (0) and vk_anykey (1) aren't keys, so they're left out.
pub fn mark(vk: u8) {
    if vk > 1 {
        KEYS[usize::from(vk / 64)].fetch_or(1 << (vk % 64), Ordering::Relaxed);
    }
}

/// The keys noted so far, lowest first
pub fn list() -> Vec<u8> {
    (2..=255u8).filter(|&vk| KEYS[usize::from(vk / 64)].load(Ordering::Relaxed) & (1 << (vk % 64)) != 0).collect()
}

/// Forgets them, for a game that's starting
pub fn clear() {
    for word in &KEYS {
        word.store(0, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_noted_once_and_in_order() {
        clear();
        for vk in [113, 13, 0, 1, 255, 13, 64, 63] {
            mark(vk);
        }
        assert_eq!(list(), [13, 63, 64, 113, 255]);
        clear();
        assert!(list().is_empty());
    }
}
