//! The processor: a 32-bit x86 with SSE2.
//!
//! It's an interpreter: it reads the program's machine code and does what it says, and never makes any of its own.

pub mod decode;
mod fast;
pub mod float80;
mod fpu;
mod slow;
mod sse;
pub mod transcendental;

use crate::memory::Memory;
use decode::Instruction;
use std::{cmp::Ordering, ops::Range};

pub use fpu::{Fpu, DOUBLE};

/// Addresses in here aren't code, but stand for everything outside of the program: Windows functions, and the places
/// where calls into the program return to. Jumping to one ends `Cpu::run`.
pub const OUTSIDE: Range<u32> = 0x10_0000..0x30_0000;

pub const EAX: usize = 0;
pub const ECX: usize = 1;
pub const EDX: usize = 2;
pub const EBX: usize = 3;
pub const ESP: usize = 4;
pub const EBP: usize = 5;
pub const ESI: usize = 6;
pub const EDI: usize = 7;
/// This one has the address of the thread's own block (the segment register fs)
pub const FS: usize = 9;

/// The bits of mxcsr that change what calculations give: how they round, and whether tiny numbers count as zero
const UNUSUAL: u32 = 0xe040;

/// The flags in eflags that mean nothing here. Programs only look whether they can be changed, to find out how old the
/// processor is.
const OTHER_FLAGS: u32 = 0x24_0000;

/// Why the processor stopped
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    /// The program jumped to an address outside of it, which is in eip
    Outside(u32),
    /// It has run as many instructions as it was allowed
    Limit,
    /// The instruction at eip couldn't be done
    Fault(Fault),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// It isn't one, or one that this processor doesn't have
    Instruction,
    /// There's no memory at this address
    Memory(u32),
    DivideByZero,
    /// The result of a division doesn't fit
    DivideOverflow,
    Breakpoint,
}

/// What comes after an instruction
enum Flow {
    Next,
    Jump(u32),
    Fault(Fault),
    /// The next one, but `run` has to look whether calculations are unusual now
    Mode,
}

/// Everything in the processor that belongs to one thread
#[derive(Clone, Debug)]
pub struct Context {
    /// eax, ecx, edx, ebx, esp, ebp, esi, edi, then one that's always zero (for addresses with fewer registers), and fs
    pub regs: [u32; 10],
    pub eip: u32,
    // The flags. The last three are kept as numbers that they can be found out from, because hardly anyone asks.
    carry: bool,
    overflow: bool,
    /// Zero if the zero flag is set
    zero: u32,
    /// Its top bit is the sign flag
    sign: u32,
    /// The parity flag is set if this has an even number of ones
    parity: u8,
    /// String instructions go downwards
    backwards: bool,
    other_flags: u32,
    pub fpu: Fpu,
    pub xmm: [sse::Vector; 8],
    pub mxcsr: u32,
}

impl Default for Context {
    fn default() -> Self {
        Self {
            regs: [0; 10],
            eip: 0,
            carry: false,
            overflow: false,
            zero: 1,
            sign: 0,
            parity: 1,
            backwards: false,
            other_flags: 0,
            fpu: Fpu::default(),
            xmm: [[0; 2]; 8],
            mxcsr: 0x1f80,
        }
    }
}

/// How far numbers of 8, 16 and 32 bits are from the top of 32
#[inline(always)]
fn room_above(size: u8) -> u32 {
    match size {
        2 => 0,
        1 => 16,
        _ => 24,
    }
}

impl Context {
    #[inline(always)]
    fn register(&self, n: u8, size: u8) -> u32 {
        let n = usize::from(n);
        match size {
            2 => self.regs[n],
            1 => self.regs[n] & 0xffff,
            // ah, ch, dh and bh come after al, cl, dl and bl
            _ if n < 4 => self.regs[n] & 0xff,
            _ => self.regs[n - 4] >> 8 & 0xff,
        }
    }

    #[inline(always)]
    fn set_register(&mut self, n: u8, size: u8, value: u32) {
        let n = usize::from(n);
        let (n, mask, value) = match size {
            2 => (n, u32::MAX, value),
            1 => (n, 0xffff, value),
            _ if n < 4 => (n, 0xff, value),
            _ => (n - 4, 0xff00, value << 8),
        };
        self.regs[n] = self.regs[n] & !mask | value & mask;
    }

    /// Without the thread's own block, which isn't in the result of lea
    #[inline(always)]
    fn plain_address(&self, i: &Instruction) -> u32 {
        self.regs[usize::from(i.base)]
            .wrapping_add(self.regs[usize::from(i.index)] << i.scale)
            .wrapping_add(i.displacement)
    }

    #[inline(always)]
    fn address(&self, i: &Instruction) -> u32 {
        let address = self.plain_address(i);
        if i.fs {
            address.wrapping_add(self.regs[FS])
        } else {
            address
        }
    }

    /// Whether a condition holds, by the last four bits of the instructions that have one
    #[inline(always)]
    fn condition(&self, kind: u8) -> bool {
        let negative = self.sign >> 31 != 0;
        let holds = match kind >> 1 & 7 {
            0 => self.overflow,
            1 => self.carry,
            2 => self.zero == 0,
            3 => self.carry || self.zero == 0,
            4 => negative,
            5 => self.parity.count_ones() & 1 == 0,
            6 => negative != self.overflow,
            _ => self.zero == 0 || negative != self.overflow,
        };
        holds != (kind & 1 != 0)
    }

    /// Sets the zero, sign and parity flags for a result
    #[inline(always)]
    fn set_result(&mut self, result: u32, size: u8) {
        let result_at_top = result << room_above(size);
        self.zero = result_at_top;
        self.sign = result_at_top;
        self.parity = result as u8;
    }

    /// add, or, adc, sbb, and, sub, xor, cmp
    #[inline(always)]
    fn alu(&mut self, kind: u8, a: u32, b: u32, size: u8) -> u32 {
        // With the numbers at the top of 32 bits, small ones carry and overflow the same way as large ones
        let room = room_above(size);
        let (a, b) = (a << room, b << room);
        let result = match kind {
            0 => {
                let sum = a.wrapping_add(b);
                self.carry = sum < a;
                self.overflow = (a ^ sum) & (b ^ sum) & 1 << 31 != 0;
                sum
            },
            1 | 4 | 6 => {
                self.carry = false;
                self.overflow = false;
                match kind {
                    1 => a | b,
                    4 => a & b,
                    _ => a ^ b,
                }
            },
            2 => {
                let sum = u64::from(a) + u64::from(b) + (u64::from(self.carry) << room);
                self.carry = sum >> 32 != 0;
                let sum = sum as u32;
                self.overflow = (a ^ sum) & (b ^ sum) & 1 << 31 != 0;
                sum
            },
            3 => {
                let taken = u64::from(b) + (u64::from(self.carry) << room);
                self.carry = u64::from(a) < taken;
                let rest = a.wrapping_sub(taken as u32);
                self.overflow = (a ^ b) & (a ^ rest) & 1 << 31 != 0;
                rest
            },
            _ => {
                let rest = a.wrapping_sub(b);
                self.carry = a < b;
                self.overflow = (a ^ b) & (a ^ rest) & 1 << 31 != 0;
                rest
            },
        };
        self.zero = result;
        self.sign = result;
        let result = result >> room;
        self.parity = result as u8;
        result
    }

    /// rol, ror, rcl, rcr, shl, shr, sal, sar
    fn shift(&mut self, kind: u8, value: u32, by: u32, size: u8) -> u32 {
        let bits = 8 << size;
        let mask = u32::MAX >> room_above(size);
        let value = value & mask;
        let by = by & 31;
        if by == 0 {
            // This doesn't even touch the flags
            return value
        }
        let top = |value: u32| value >> (bits - 1) & 1 != 0;
        let second = |value: u32| value >> (bits - 2) & 1 != 0;
        match kind {
            0 => {
                let by = by % bits;
                let result = if by == 0 { value } else { (value << by | value >> (bits - by)) & mask };
                self.carry = result & 1 != 0;
                self.overflow = top(result) != self.carry;
                result
            },
            1 => {
                let by = by % bits;
                let result = if by == 0 { value } else { (value >> by | value << (bits - by)) & mask };
                self.carry = top(result);
                self.overflow = top(result) != second(result);
                result
            },
            2 => {
                let mut result = value;
                for _ in 0..by % (bits + 1) {
                    let carry = u32::from(self.carry);
                    self.carry = top(result);
                    result = (result << 1 | carry) & mask;
                }
                self.overflow = top(result) != self.carry;
                result
            },
            3 => {
                let mut result = value;
                for _ in 0..by % (bits + 1) {
                    let carry = u32::from(self.carry);
                    self.carry = result & 1 != 0;
                    result = result >> 1 | carry << (bits - 1);
                }
                self.overflow = top(result) != second(result);
                result
            },
            5 => {
                let wide = u64::from(value);
                let result = (wide >> by) as u32;
                self.carry = wide >> (by - 1) & 1 != 0;
                self.overflow = top(value);
                self.set_result(result, size);
                result
            },
            7 => {
                let room = room_above(size);
                let wide = i64::from((value << room) as i32 >> room);
                let result = (wide >> by) as u32 & mask;
                self.carry = wide >> (by - 1) & 1 != 0;
                self.overflow = false;
                self.set_result(result, size);
                result
            },
            _ => {
                let wide = u64::from(value) << by;
                let result = wide as u32 & mask;
                self.carry = wide >> bits & 1 != 0;
                self.overflow = top(result) != self.carry;
                self.set_result(result, size);
                result
            },
        }
    }

    /// Sets the flags for a comparison of floating point numbers. None means that one of them is NaN.
    #[inline(always)]
    fn set_order(&mut self, order: Option<Ordering>) {
        self.carry = matches!(order, None | Some(Ordering::Less));
        self.zero = u32::from(!matches!(order, None | Some(Ordering::Equal)));
        self.parity = u8::from(order.is_some());
        self.sign = 0;
        self.overflow = false;
    }

    /// The ones that lahf gives: sign, zero, parity, carry (and one that's always set)
    #[inline(always)]
    fn low_flags(&self) -> u32 {
        (self.sign >> 31) << 7
            | u32::from(self.zero == 0) << 6
            | (!self.parity.count_ones() & 1) << 2
            | 2
            | u32::from(self.carry)
    }

    pub fn flags(&self) -> u32 {
        let flags = [
            (self.carry, 0),
            (true, 1),
            (self.parity.count_ones() & 1 == 0, 2),
            (self.zero == 0, 6),
            (self.sign >> 31 != 0, 7),
            // Interrupts are on
            (true, 9),
            (self.backwards, 10),
            (self.overflow, 11),
        ];
        flags.iter().fold(self.other_flags, |all, (set, place)| all | u32::from(*set) << place)
    }

    pub fn set_flags(&mut self, flags: u32) {
        let set = |place: u32| flags >> place & 1 != 0;
        self.carry = set(0);
        self.parity = u8::from(!set(2));
        self.zero = u32::from(!set(6));
        self.sign = u32::from(set(7)) << 31;
        self.backwards = set(10);
        self.overflow = set(11);
        self.other_flags = flags & OTHER_FLAGS;
    }
}

pub struct Cpu {
    /// The thread that runs
    pub now: Context,
    pub memory: Memory,
    /// How many instructions it has done
    pub count: u64,
    /// `run` ends at the first jump after `count` got here
    pub limit: u64,
    /// What the time stamp counter has, apart from the number of instructions
    pub ticks: u64,
    /// Does everything the slow way, for finding out whether the fast one does the same
    pub slowly: bool,
    code: fast::Code,
}

impl Cpu {
    pub fn new(memory: Memory) -> Self {
        Self {
            now: Context::default(),
            memory,
            count: 0,
            limit: u64::MAX,
            ticks: 0,
            slowly: false,
            code: fast::Code::new(),
        }
    }

    /// Runs the thread from eip on
    pub fn run(&mut self) -> Stop {
        loop {
            let usual = self.now.mxcsr & UNUSUAL == 0 && !self.slowly;
            let stop = if usual { self.run_fast() } else { self.run_slowly() };
            if let Some(stop) = stop {
                break stop
            }
        }
    }

    /// Must be called when code has changed that may have been run already
    pub fn forget_code(&mut self) {
        self.code = fast::Code::new();
    }

    pub fn push(&mut self, value: u32) {
        let top = self.now.regs[ESP].wrapping_sub(4);
        self.now.regs[ESP] = top;
        self.memory.set(top, value);
    }

    pub fn pop(&mut self) -> u32 {
        let top = self.now.regs[ESP];
        self.now.regs[ESP] = top.wrapping_add(4);
        self.memory.get(top)
    }
}
