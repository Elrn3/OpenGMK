//! The PC's memory: one flat piece, as a 32-bit Windows program sees it.

use std::{
    alloc::{alloc_zeroed, dealloc, handle_alloc_error, Layout},
    cell::Cell,
};

/// How much there is. The system only gives real memory to the parts that are used.
pub const SIZE: usize = 0x5000_0000;
/// Nothing is below this, so that using a null pointer is found out
pub const LOWEST: u32 = 0x1_0000;
/// Addresses that `usable` accepts are this far above `LOWEST` at most. (The last few bytes are left out, so that
/// even the largest value read there is still inside.)
pub const RANGE: u32 = (SIZE - LOWEST as usize - 0x20) as u32;

pub struct Memory {
    bytes: *mut u8,
    /// The first address that was used without being there
    fault: Cell<Option<u32>>,
}

/// Values that can be copied from and to memory as they are
pub trait Plain: Copy + Default {}
impl Plain for u8 {}
impl Plain for u16 {}
impl Plain for u32 {}
impl Plain for u64 {}
impl Plain for i8 {}
impl Plain for i16 {}
impl Plain for i32 {}
impl Plain for f32 {}
impl Plain for f64 {}

impl Memory {
    pub fn new() -> Self {
        let bytes = unsafe { alloc_zeroed(Self::layout()) };
        if bytes.is_null() {
            handle_alloc_error(Self::layout());
        }
        Self { bytes, fault: Cell::new(None) }
    }

    /// (With more than 16 here, some systems would write zeros to all of it right away)
    fn layout() -> Layout {
        Layout::from_size_align(SIZE, 16).unwrap()
    }

    /// Where the first byte is, for the interpreter's own loop. It checks addresses itself.
    pub fn bytes(&self) -> *mut u8 {
        self.bytes
    }

    #[inline(always)]
    fn usable(&self, address: u32) -> bool {
        if address.wrapping_sub(LOWEST) < RANGE {
            true
        } else {
            self.set_fault(address);
            false
        }
    }

    #[cold]
    #[inline(never)]
    fn set_fault(&self, address: u32) {
        if self.fault.get().is_none() {
            self.fault.set(Some(address));
        }
    }

    /// The first bad address since the last time this was called
    #[inline(always)]
    pub fn take_fault(&self) -> Option<u32> {
        if self.fault.get().is_some() {
            self.fault.take()
        } else {
            None
        }
    }

    pub fn has_fault(&self) -> bool {
        self.fault.get().is_some()
    }

    /// The value at an address. A bad address gives zero, and `take_fault` tells about it.
    #[inline(always)]
    pub fn get<T: Plain>(&self, address: u32) -> T {
        if self.usable(address) {
            // Inside `bytes`, and any bits are fine for a `Plain` type
            unsafe { self.bytes.add(address as usize).cast::<T>().read_unaligned() }
        } else {
            T::default()
        }
    }

    #[inline(always)]
    pub fn set<T: Plain>(&mut self, address: u32, value: T) {
        if self.usable(address) {
            unsafe { self.bytes.add(address as usize).cast::<T>().write_unaligned(value) }
        }
    }

    pub fn u8(&self, address: u32) -> u8 {
        self.get(address)
    }

    pub fn u16(&self, address: u32) -> u16 {
        self.get(address)
    }

    pub fn u32(&self, address: u32) -> u32 {
        self.get(address)
    }

    pub fn u64(&self, address: u32) -> u64 {
        self.get(address)
    }

    pub fn f32(&self, address: u32) -> f32 {
        self.get(address)
    }

    /// Whether all of these addresses can be used
    pub fn has(&self, address: u32, length: usize) -> bool {
        address >= LOWEST && address as usize + length <= SIZE
    }

    /// Some bytes, or none and a fault if they aren't all there
    pub fn slice(&self, address: u32, length: usize) -> &[u8] {
        if length == 0 {
            &[]
        } else if self.has(address, length) {
            unsafe { std::slice::from_raw_parts(self.bytes.add(address as usize), length) }
        } else {
            self.set_fault(address);
            &[]
        }
    }

    pub fn slice_mut(&mut self, address: u32, length: usize) -> &mut [u8] {
        if length == 0 {
            &mut []
        } else if self.has(address, length) {
            unsafe { std::slice::from_raw_parts_mut(self.bytes.add(address as usize), length) }
        } else {
            self.set_fault(address);
            &mut []
        }
    }

    pub fn write(&mut self, address: u32, data: &[u8]) {
        let place = self.slice_mut(address, data.len());
        if place.len() == data.len() {
            place.copy_from_slice(data);
        }
    }

    pub fn fill(&mut self, address: u32, length: usize, value: u8) {
        self.slice_mut(address, length).fill(value);
    }

    /// Fills a part with zeros, and gives the system back what it can of the real memory behind it
    pub fn discard(&mut self, address: u32, length: usize) {
        #[cfg(any(target_os = "android", target_os = "linux"))]
        if self.has(address, length) {
            extern "C" {
                fn madvise(address: *mut std::ffi::c_void, length: usize, advice: i32) -> i32;
            }
            const DONT_NEED: i32 = 4;
            // Only whole pages, of any size that systems have (4 or 16 KB)
            const PAGE: usize = 0x4000;
            let start = self.bytes as usize + address as usize;
            let (first, last) = ((start + PAGE - 1) & !(PAGE - 1), (start + length) & !(PAGE - 1));
            if first < last && unsafe { madvise(first as *mut _, last - first, DONT_NEED) } == 0 {
                self.fill(address, first - start, 0);
                self.fill(address + (last - start) as u32, start + length - last, 0);
                return
            }
        }
        self.fill(address, length, 0);
    }

    /// Copies bytes that may overlap, like memmove
    pub fn copy(&mut self, from: u32, to: u32, length: usize) {
        if length > 0 && self.has(from, length) && self.has(to, length) {
            unsafe {
                std::ptr::copy(self.bytes.add(from as usize), self.bytes.add(to as usize), length);
            }
        } else if length > 0 {
            self.set_fault(if self.has(from, length) { to } else { from });
        }
    }

    /// The bytes up to a zero
    pub fn text(&self, address: u32) -> &[u8] {
        let mut end = address;
        while self.u8(end) != 0 {
            end += 1;
        }
        self.slice(address, (end - address) as usize)
    }

    /// The 16-bit letters up to a zero
    pub fn wide(&self, address: u32) -> Vec<u16> {
        let mut letters = Vec::new();
        let mut at = address;
        loop {
            match self.u16(at) {
                0 => break letters,
                letter => letters.push(letter),
            }
            at += 2;
        }
    }

    pub fn wide_string(&self, address: u32) -> String {
        String::from_utf16_lossy(&self.wide(address))
    }

    pub fn write_text(&mut self, address: u32, text: &[u8]) {
        self.write(address, text);
        self.set(address + text.len() as u32, 0u8);
    }

    pub fn write_wide(&mut self, address: u32, letters: &[u16]) {
        for (i, letter) in letters.iter().chain(&[0]).enumerate() {
            self.set(address + 2 * i as u32, *letter);
        }
    }
}

impl Default for Memory {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Memory {
    fn drop(&mut self) {
        unsafe { dealloc(self.bytes, Self::layout()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bad_addresses_are_noticed() {
        let mut memory = Memory::new();
        memory.set(0x2_0000, 0x1234_5678u32);
        assert_eq!(memory.u32(0x2_0000), 0x1234_5678);
        assert_eq!(memory.u16(0x2_0002), 0x1234);
        assert_eq!(memory.take_fault(), None);
        assert_eq!(memory.u32(4), 0);
        memory.set(SIZE as u32 - 1, 1u32);
        assert_eq!(memory.take_fault(), Some(4));
        assert_eq!(memory.take_fault(), None);
        assert!(memory.slice(SIZE as u32 - 4, 8).is_empty());
        assert_eq!(memory.take_fault(), Some(SIZE as u32 - 4));
    }

    #[test]
    fn text() {
        let mut memory = Memory::new();
        memory.write_text(0x2_0000, b"abc");
        assert_eq!(memory.text(0x2_0000), b"abc");
        memory.write_wide(0x2_0010, &[0x41, 0x3042]);
        assert_eq!(memory.wide_string(0x2_0010), "Aあ");
        memory.copy(0x2_0000, 0x2_0001, 3);
        assert_eq!(memory.text(0x2_0000), b"aabc");
        memory.fill(0x2_0000, 0x1_0000, 7);
        memory.discard(0x2_0001, 0xfffe);
        assert_eq!((memory.u16(0x2_0000), memory.u16(0x2_fffe)), (7, 0x700));
        assert!(memory.slice(0x2_0001, 0xfffe).iter().all(|&b| b == 0));
    }
}
