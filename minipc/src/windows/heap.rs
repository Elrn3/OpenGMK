//! Memory that programs ask for.
//!
//! All heaps are one. Blocks have a header of 8 bytes in front of them: how long the program wanted it, and how long it
//! is, together with a mark that it's in use.

use super::{functions, Pc, Reply};
use crate::memory::SIZE;
use std::collections::{BTreeMap, BTreeSet};

/// Blocks have lengths in steps of this, header included, and are at multiples of it
const STEP: u32 = 16;
const HEADER: u32 = 8;
/// Up to this length, free blocks are only used again for others of the same length
const SMALL: u32 = 1024;
/// How much is set aside for small ones at a time
const RUN: u32 = 0x1_0000;
/// From this length on, blocks are always full of zeros at first, and give their real memory back when they're freed
const LARGE: u32 = 0x10_0000;
/// In the lowest bits of a block's length
const IN_USE: u32 = 5;

/// Pieces of memory from their headers on
pub(super) struct Heap {
    /// Free pieces by where they are
    by_place: BTreeMap<u32, u32>,
    /// The same ones by length
    by_length: BTreeSet<(u32, u32)>,
    /// Free small ones for each length
    small: Vec<Vec<u32>>,
    /// Where the next small one comes from
    run: (u32, u32),
    /// Nothing from here on was ever used, so it's all zeros
    unused: u32,
    /// Memory in whole pages: the block that it's in, and its length
    pages: BTreeMap<u32, (u32, u32)>,
    in_use: u32,
}

impl Heap {
    /// `start` has to be a multiple of `STEP`
    pub fn new(start: u32) -> Self {
        let first = start + STEP - HEADER;
        let length = (SIZE as u32 - 0x1_0000 - first) & !(STEP - 1);
        Self {
            by_place: BTreeMap::from([(first, length)]),
            by_length: BTreeSet::from([(length, first)]),
            small: vec![Vec::new(); (SMALL / STEP + 1) as usize],
            run: (0, 0),
            unused: first,
            pages: BTreeMap::new(),
            in_use: 0,
        }
    }

    /// The best free piece of at least this length, without what's too much
    fn take(&mut self, length: u32) -> Option<u32> {
        let &(found, place) = self.by_length.range((length, 0)..).next()?;
        self.by_length.remove(&(found, place));
        self.by_place.remove(&place);
        if found > length {
            self.by_length.insert((found - length, place + length));
            self.by_place.insert(place + length, found - length);
        }
        self.unused = self.unused.max(place + length);
        Some(place)
    }

    fn take_small(&mut self, length: u32) -> Option<u32> {
        if let Some(place) = self.small[(length / STEP) as usize].pop() {
            return Some(place)
        }
        let (at, end) = self.run;
        if end - at < length {
            // (What's left of the last run is lost)
            let start = self.take(RUN)?;
            self.run = (start, start + RUN);
        }
        let place = self.run.0;
        self.run.0 += length;
        Some(place)
    }

    /// Puts a piece back, together with free ones next to it
    fn put(&mut self, mut place: u32, mut length: u32) {
        if let Some((&before, &its_length)) = self.by_place.range(..place).next_back() {
            if before + its_length == place {
                self.by_place.remove(&before);
                self.by_length.remove(&(its_length, before));
                place = before;
                length += its_length;
            }
        }
        if let Some(&its_length) = self.by_place.get(&(place + length)) {
            self.by_place.remove(&(place + length));
            self.by_length.remove(&(its_length, place + length));
            length += its_length;
        }
        self.by_place.insert(place, length);
        self.by_length.insert((length, place));
    }
}

impl Pc {
    /// Some memory for the program, or null if there isn't enough
    pub(super) fn allocate(&mut self, size: u32) -> u32 {
        self.allocate_block(size, false)
    }

    /// The same, but full of zeros
    pub(super) fn allocate_zeroed(&mut self, size: u32) -> u32 {
        self.allocate_block(size, true)
    }

    fn allocate_block(&mut self, size: u32, zeroed: bool) -> u32 {
        if size > SIZE as u32 {
            return 0
        }
        let length = (size + HEADER + STEP - 1) & !(STEP - 1);
        let unused = self.heap.unused;
        let place = if length <= SMALL { self.heap.take_small(length) } else { self.heap.take(length) };
        let Some(place) = place else {
            let in_use = self.heap.in_use;
            self.log(format_args!("out of memory: {} bytes wanted, {} in use", size, in_use));
            return 0
        };
        self.heap.in_use += length;
        self.cpu.memory.set(place, size);
        self.cpu.memory.set(place + 4, length | IN_USE);
        let address = place + HEADER;
        if address < unused {
            let used = (length - HEADER).min(unused - address) as usize;
            if length >= LARGE {
                self.cpu.memory.discard(address, used);
            } else if zeroed {
                self.cpu.memory.fill(address, used.min(size as usize), 0);
            }
        }
        address
    }

    /// How long the program wanted a block, and how long it is, unless it isn't one
    fn block(&self, address: u32) -> Option<(u32, u32)> {
        let place = address.wrapping_sub(HEADER);
        if address % STEP != 0 || address < STEP || !self.cpu.memory.has(place, HEADER as usize) {
            return None
        }
        let (size, length) = (self.cpu.memory.u32(place), self.cpu.memory.u32(place + 4));
        (length % STEP == IN_USE).then_some((size, length - IN_USE))
    }

    pub(super) fn free(&mut self, address: u32) -> bool {
        if address == 0 {
            return true
        }
        let Some((_, length)) = self.block(address) else {
            self.note(format_args!("something was freed that isn't a block: {:x}", address));
            return false
        };
        let place = address - HEADER;
        self.heap.in_use -= length;
        self.cpu.memory.set(place + 4, length);
        if length <= SMALL {
            self.heap.small[(length / STEP) as usize].push(place);
        } else {
            if length >= LARGE {
                self.cpu.memory.discard(place, length as usize);
            }
            self.heap.put(place, length);
        }
        true
    }

    /// Makes a block longer or shorter. With `stay`, it's null if it would have to be somewhere else for that.
    pub(super) fn reallocate(&mut self, address: u32, size: u32, zeroed: bool, stay: bool) -> u32 {
        let Some((old, length)) = self.block(address) else { return 0 };
        if size <= length - HEADER && (length <= SMALL || size > length / 2 || stay) {
            if zeroed && size > old {
                self.cpu.memory.fill(address + old, (size - old) as usize, 0);
            }
            self.cpu.memory.set(address - HEADER, size);
            return address
        }
        if stay {
            return 0
        }
        let new = self.allocate_block(size, zeroed);
        if new != 0 {
            self.cpu.memory.copy(address, new, old.min(size) as usize);
            self.free(address);
        }
        new
    }

    /// Memory at a multiple of 64 KB that's full of zeros
    pub(super) fn pages(&mut self, size: u32) -> u32 {
        const ALIGN: u32 = 0x1_0000;
        let size = (size.min(SIZE as u32) + 0xfff) & !0xfff;
        let block = self.allocate_zeroed(size + ALIGN);
        if block == 0 {
            return 0
        }
        let address = (block + ALIGN - 1) & !(ALIGN - 1);
        self.heap.pages.insert(address, (block, size));
        address
    }

    pub(super) fn free_pages(&mut self, address: u32) -> bool {
        match self.heap.pages.remove(&address) {
            Some((block, _)) => self.free(block),
            None => false,
        }
    }

    /// The pages from `pages` that an address is in: where they start, and how long they are
    pub(super) fn pages_around(&self, address: u32) -> Option<(u32, u32)> {
        let (&start, &(_, size)) = self.heap.pages.range(..=address).next_back()?;
        (address - start < size).then_some((start, size))
    }
}

/// Flags of HeapAlloc and HeapReAlloc
const ZERO_MEMORY: u32 = 8;
const IN_PLACE_ONLY: u32 = 0x10;
/// Flags of GlobalAlloc and LocalAlloc
const ZERO_INIT: u32 = 0x40;
/// What VirtualAlloc and VirtualFree do
const COMMIT: u32 = 0x1000;
const DECOMMIT: u32 = 0x4000;
const RELEASE: u32 = 0x8000;

/// Handles for heaps. They don't lead to anything.
pub(super) const PROCESS_HEAP: u32 = 0x2f_0000;
const OTHER_HEAP: u32 = 0x2f_0010;

functions! { FUNCTIONS, stdcall, pc:
    GetProcessHeap() { PROCESS_HEAP }
    HeapCreate(_options, _initial, _maximum) { OTHER_HEAP }
    HeapDestroy(_heap) { true }
    HeapSetInformation(_heap, _class, _information, _length) { true }
    HeapQueryInformation(_heap, _class, _information, _length, _returned) { false }
    HeapLock(_heap) { true }
    HeapUnlock(_heap) { true }
    HeapValidate(_heap, _flags, _block) { true }
    HeapWalk(_heap, _entry) { false }
    HeapCompact(_heap, _flags) { 0 }
    HeapAlloc(_heap, flags, size) { pc.allocate_block(size, flags & ZERO_MEMORY != 0) }
    HeapFree(_heap, _flags, block) { pc.free(block) }
    HeapReAlloc(_heap, flags, block, size) {
        pc.reallocate(block, size, flags & ZERO_MEMORY != 0, flags & IN_PLACE_ONLY != 0)
    }
    HeapSize(_heap, _flags, block) { pc.block(block).map_or(u32::MAX, |(size, _)| size) }

    GlobalAlloc(flags, size) { pc.allocate_block(size, flags & ZERO_INIT != 0) }
    GlobalReAlloc(block, size, flags) { pc.reallocate(block, size, flags & ZERO_INIT != 0, false) }
    GlobalFree(block) { if pc.free(block) { 0 } else { block } }
    GlobalLock(block) { block }
    GlobalUnlock(_block) { true }
    GlobalSize(block) { pc.block(block).map_or(0, |(size, _)| size) }
    GlobalHandle(block) { block }
    LocalAlloc(flags, size) { pc.allocate_block(size, flags & ZERO_INIT != 0) }
    LocalReAlloc(block, size, flags) { pc.reallocate(block, size, flags & ZERO_INIT != 0, false) }
    LocalFree(block) { if pc.free(block) { 0 } else { block } }
    LocalLock(block) { block }
    LocalUnlock(_block) { true }
    LocalSize(block) { pc.block(block).map_or(0, |(size, _)| size) }

    VirtualAlloc(address, size, kind, _protection) {
        match address {
            0 => pc.pages(size),
            _ if pc.pages_around(address).is_some() && kind & COMMIT != 0 => address & !0xfff,
            // Nobody gets to say where things are
            _ => 0,
        }
    }
    VirtualFree(address, size, kind) {
        if kind & RELEASE != 0 {
            pc.free_pages(address)
        } else if let (true, Some((start, whole))) = (kind & DECOMMIT != 0, pc.pages_around(address)) {
            let end = if size == 0 { start + whole } else { (address + size).min(start + whole) };
            pc.cpu.memory.discard(address, (end - address) as usize);
            true
        } else {
            false
        }
    }
    VirtualProtect(_address, _size, _protection, old) {
        // Everything can always be read, written and run
        pc.cpu.memory.set(old, 0x40u32);
        true
    }
    VirtualLock(_address, _size) { true }
    VirtualUnlock(_address, _size) { true }
    FlushInstructionCache(_process, _address, _size) {
        pc.cpu.forget_code();
        true
    }
    VirtualQuery(address, information, length) {
        const FREE: u32 = 0x1_0000;
        const PRIVATE: u32 = 0x2_0000;
        const IMAGE: u32 = 0x100_0000;
        let page = address & !0xfff;
        let module = pc.modules.iter().find(|module| module.contains(address)).map(|m| (m.base, m.size, IMAGE));
        let found = module.or_else(|| pc.pages_around(address).map(|(start, size)| (start, size, PRIVATE)));
        let fields = match found {
            Some((start, size, kind)) => [page, start, 0x40, start + size - page, COMMIT, 0x40, kind],
            None if pc.cpu.memory.has(address, 1) => [page, page, 4, 0x1000, COMMIT, 4, PRIVATE],
            None => [page, 0, 0, 0x1000, FREE, 1, 0],
        };
        if length < 28 {
            Reply::Value(0)
        } else {
            for (n, field) in (0..).zip(fields) {
                pc.cpu.memory.set(information + 4 * n, field);
            }
            Reply::Value(28)
        }
    }
    IsBadReadPtr(address, size) { !pc.cpu.memory.has(address, size as usize) }
    IsBadWritePtr(address, size) { !pc.cpu.memory.has(address, size as usize) }
    IsBadCodePtr(address) { !pc.cpu.memory.has(address, 1) }
    GlobalMemoryStatus(status) {
        let memory = &mut pc.cpu.memory;
        const MOST: u32 = 0x7fff_ffff;
        for (n, size) in (0..).zip([32, 25, MOST, MOST, MOST, MOST, SIZE as u32, SIZE as u32 / 2]) {
            memory.set(status + 4 * n, size);
        }
    }
    GlobalMemoryStatusEx(status) {
        let memory = &mut pc.cpu.memory;
        memory.set(status + 4, 25u32); // percent in use
        for (n, size) in (0..).zip([8u64 << 30, 6 << 30, 16 << 30, 12 << 30, SIZE as u64, (SIZE as u64) / 2, 0]) {
            memory.set(status + 8 + 8 * n, size);
        }
        true
    }
}
