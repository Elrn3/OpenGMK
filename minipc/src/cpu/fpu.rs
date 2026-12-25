//! The x87: eight registers of 80 bits that work as a stack.
//!
//! Nearly everything programs put in them has 64 bits or fewer, and nearly every calculation is rounded to 53 bits, so
//! the registers are kept as normal 64-bit numbers for as long as that makes no difference.

use super::{
    decode::Instruction,
    float80::{Mode, Rounding, F80},
    transcendental, Cpu, Fault, Flow,
};
use std::cmp::Ordering;

/// A number in a register
#[derive(Clone, Copy, Debug)]
pub enum Number {
    Short(f64),
    /// One that has more in it than 64 bits can hold
    Long(F80),
}

use Number::{Long, Short};

#[derive(Clone, Debug)]
pub struct Fpu {
    short: [f64; 8],
    long: [F80; 8],
    /// A bit for each register that has its number in `long`
    is_long: u8,
    top: usize,
    control: u16,
    /// The bits of the status that say how a comparison went
    condition: u16,
    /// What the control word says
    rounding: Rounding,
}

/// The result of comparing, as the status has it
const BELOW: u16 = 0x100;
const EQUAL: u16 = 0x4000;
const UNORDERED: u16 = 0x4500;
/// The bit that says that an instruction isn't done, or couldn't do anything
const INCOMPLETE: u16 = 0x400;

/// The control words after a reset, and as Microsoft's runtime library sets it (53 bits)
pub const RESET: u16 = 0x37f;
pub const DOUBLE: u16 = 0x27f;

/// Makes a signalling NaN a quiet one, as loading it does
fn quiet(value: f64) -> f64 {
    if value.is_nan() {
        f64::from_bits(value.to_bits() | 1 << 51)
    } else {
        value
    }
}

/// The number next to one that isn't zero
fn neighbour(value: f64, up: bool) -> f64 {
    let bits = value.to_bits();
    f64::from_bits(if (value > 0.0) == up { bits + 1 } else { bits - 1 })
}

/// How the x87 is set nearly always
const USUAL: Rounding = Rounding { bits: 53, mode: Mode::Nearest };

/// Rounds a result to what the control word says, if that can be done with 64-bit numbers. `value` is the nearest one
/// of them, and `missing` has the sign of what the exact result is more than that.
fn finish(value: f64, missing: f64, rounding: Rounding) -> Option<f64> {
    if missing == 0.0 && rounding.bits != 24 {
        return Some(value)
    }
    match rounding.bits {
        53 => Some(match rounding.mode {
            Mode::Down if missing < 0.0 => neighbour(value, false),
            Mode::Up if missing > 0.0 => neighbour(value, true),
            Mode::Zero if (value > 0.0) != (missing > 0.0) => neighbour(value, missing > 0.0),
            _ => value,
        }),
        24 => {
            // Rounding twice goes wrong if the first one makes it look as if the result were exactly between two
            // numbers. It never does if the last bit is always set when something is missing.
            let odd = value.to_bits() & 1 != 0;
            let value = if missing != 0.0 && !odd { neighbour(value, missing > 0.0) } else { value };
            shorten(value, rounding.mode).map(f64::from)
        },
        _ => None,
    }
}

/// Rounds to 32 bits, unless the result is too small or too large to be a normal number there
fn shorten(value: f64, mode: Mode) -> Option<f32> {
    let near = value as f32;
    if value == 0.0 {
        return Some(near)
    }
    if !near.is_normal() || near.abs() == f32::MIN_POSITIVE {
        return None
    }
    let missing = value - f64::from(near);
    let further = f32::from_bits(near.to_bits() + 1);
    let closer = f32::from_bits(near.to_bits() - 1);
    let result = match mode {
        Mode::Down if missing < 0.0 => if value < 0.0 { further } else { closer },
        Mode::Up if missing > 0.0 => if value > 0.0 { further } else { closer },
        Mode::Zero if missing != 0.0 && (value > 0.0) != (missing > 0.0) => closer,
        _ => near,
    };
    result.is_finite().then_some(result)
}

/// Whether products and quotients of numbers like this one, and what's missing from those, are normal numbers
fn moderate(value: f64) -> bool {
    (1e-130..1e130).contains(&value.abs())
}

fn add(a: f64, b: f64, rounding: Rounding) -> Option<f64> {
    let sum = a + b;
    if !(sum.is_normal() && (a == 0.0 || moderate(a)) && (b == 0.0 || moderate(b))) {
        return None
    }
    let second = sum - a;
    finish(sum, (a - (sum - second)) + (b - second), rounding)
}

/// What's missing from a product that's been rounded
fn missing_from_product(a: f64, b: f64, product: f64) -> f64 {
    // The products of halves of the numbers are exact
    let halves = |value: f64| {
        let large = value * 134217729.0;
        let upper = large - (large - value);
        (upper, value - upper)
    };
    let ((a1, a2), (b1, b2)) = (halves(a), halves(b));
    ((a1 * b1 - product) + a1 * b2 + a2 * b1) + a2 * b2
}

fn multiply(a: f64, b: f64, rounding: Rounding) -> Option<f64> {
    if !(moderate(a) && moderate(b)) {
        return None
    }
    let product = a * b;
    finish(product, missing_from_product(a, b, product), rounding)
}

fn divide(a: f64, b: f64, rounding: Rounding) -> Option<f64> {
    if !(moderate(a) && moderate(b)) {
        return None
    }
    let quotient = a / b;
    let back = quotient * b;
    let rest = (a - back) - missing_from_product(quotient, b, back);
    finish(quotient, if b < 0.0 { -rest } else { rest }, rounding)
}

fn square_root(value: f64, rounding: Rounding) -> Option<f64> {
    if value < 0.0 || !moderate(value) {
        return None
    }
    let root = value.sqrt();
    let back = root * root;
    finish(root, (value - back) - missing_from_product(root, root, back), rounding)
}

/// Rounds to a whole number
pub fn whole(value: f64, mode: Mode) -> f64 {
    match mode {
        Mode::Nearest => {
            let rounded = value.round();
            // Halves go to the even neighbour
            if (value - value.trunc()).abs() == 0.5 && rounded % 2.0 != 0.0 {
                (rounded - value.signum()).copysign(value)
            } else {
                rounded
            }
        },
        Mode::Down => value.floor(),
        Mode::Up => value.ceil(),
        Mode::Zero | Mode::Odd => value.trunc(),
    }
}

impl Number {
    /// One from memory for a calculation. NaNs stay as they are, because a signalling one is only taken as the result
    /// if there's no quiet one.
    #[inline(always)]
    pub fn from_f32_bits(bits: u32) -> Self {
        let value = f32::from_bits(bits);
        if value.is_nan() {
            Self::nan(bits >> 31 != 0, u64::from(bits) << 40)
        } else {
            Short(value.into())
        }
    }

    #[inline(always)]
    pub fn from_f64_bits(bits: u64) -> Self {
        let value = f64::from_bits(bits);
        if value.is_nan() {
            Self::nan(bits >> 63 != 0, bits << 11)
        } else {
            Short(value)
        }
    }

    #[cold]
    fn nan(negative: bool, fraction: u64) -> Self {
        Long(F80::new(negative, 0x7fff, fraction | 1 << 63))
    }

    fn long(self) -> F80 {
        match self {
            Short(value) => F80::from_f64(value),
            Long(value) => value,
        }
    }

    fn from_long(value: F80) -> Self {
        value.as_f64().map_or(Long(value), Short)
    }

    fn compare(self, other: Self) -> Option<Ordering> {
        match (self, other) {
            (Short(a), Short(b)) => a.partial_cmp(&b),
            (a, b) => a.long().compare(b.long()),
        }
    }

    fn to_f64(self, mode: Mode) -> f64 {
        match self {
            Short(value) => value,
            Long(value) => value.to_f64(mode),
        }
    }

    fn to_f32(self, mode: Mode) -> f32 {
        match self {
            Short(value) if mode == Mode::Nearest => value as f32,
            Short(value) => shorten(value, mode).unwrap_or_else(|| self.long().to_f32(mode)),
            Long(value) => value.to_f32(mode),
        }
    }

    /// As a whole number of this many bits, or the lowest one if it doesn't fit
    fn to_integer(self, bits: u32, mode: Mode) -> i64 {
        let lowest = i64::MIN >> (64 - bits);
        let value = match self {
            Short(value) if value.abs() < 4e18 => Some(whole(value, mode) as i64),
            value => value.long().to_i64(mode),
        };
        value.filter(|value| (lowest..=-(lowest + 1)).contains(value)).unwrap_or(lowest)
    }
}

impl Default for Fpu {
    fn default() -> Self {
        let mut fpu = Self {
            short: [0.0; 8],
            long: [F80::ZERO; 8],
            is_long: 0,
            top: 0,
            control: 0,
            condition: 0,
            rounding: super::float80::NEAREST,
        };
        fpu.set_control(DOUBLE);
        fpu
    }
}

impl Fpu {
    pub fn control(&self) -> u16 {
        self.control
    }

    pub fn set_control(&mut self, control: u16) {
        self.control = control;
        self.rounding = Rounding {
            bits: match control >> 8 & 3 {
                0 => 24,
                2 => 53,
                _ => 64,
            },
            mode: [Mode::Nearest, Mode::Down, Mode::Up, Mode::Zero][usize::from(control >> 10 & 3)],
        };
    }

    fn status(&self) -> u16 {
        (self.top as u16) << 11 | self.condition
    }

    fn set_status(&mut self, status: u16) {
        self.top = usize::from(status >> 11 & 7);
        self.condition = status & 0x4700;
    }

    #[inline(always)]
    fn place(&self, i: usize) -> usize {
        (self.top + i) & 7
    }

    #[inline(always)]
    fn get(&self, i: usize) -> Number {
        let place = self.place(i);
        if self.is_long >> place & 1 == 0 {
            Short(self.short[place])
        } else {
            Long(self.long[place])
        }
    }

    #[inline(always)]
    fn set(&mut self, i: usize, value: Number) {
        let place = self.place(i);
        match value {
            Short(value) => {
                self.short[place] = value;
                self.is_long &= !(1 << place);
            },
            Long(value) => {
                self.long[place] = value;
                self.is_long |= 1 << place;
            },
        }
    }

    #[inline(always)]
    fn push(&mut self, value: Number) {
        self.top = (self.top + 7) & 7;
        self.set(0, value);
    }

    #[inline(always)]
    pub fn push_f64(&mut self, value: f64) {
        self.push(Short(quiet(value)));
    }

    /// The number on top, for the most common stores
    #[inline(always)]
    pub fn top_f64(&self) -> f64 {
        self.get(0).to_f64(self.rounding.mode)
    }

    #[inline(always)]
    pub fn top_f32(&self) -> f32 {
        self.get(0).to_f32(self.rounding.mode)
    }

    pub fn top_i32(&self) -> u32 {
        self.get(0).to_integer(32, self.rounding.mode) as u32
    }

    #[inline(always)]
    pub fn drop_top(&mut self) {
        self.top = (self.top + 1) & 7;
    }

    pub fn copy_to_top(&mut self, i: usize) {
        let value = self.get(i);
        self.push(value);
    }

    pub fn exchange(&mut self, i: usize) {
        let (a, b) = (self.get(0), self.get(i));
        self.set(0, b);
        self.set(i, a);
    }

    /// add, mul, (compare, compare and pop,) sub, reversed sub, div, reversed div, by the instruction's number
    #[inline(always)]
    fn calculate(&self, kind: u8, a: Number, b: Number) -> Number {
        if let (Short(a), Short(b)) = (a, b) {
            let (value, exact_zero) = match kind {
                0 => (a + b, true),
                1 => (a * b, a == 0.0 || b == 0.0),
                4 => (a - b, true),
                5 => (b - a, true),
                6 => (a / b, a == 0.0),
                _ => (b / a, b == 0.0),
            };
            // The x87's exponents go further, so results that are too small or too large for 64 bits aren't yet for it
            if self.rounding == USUAL && (value.is_normal() || value == 0.0 && exact_zero) {
                return Short(value)
            }
        }
        self.calculate_carefully(kind, a, b)
    }

    fn calculate_carefully(&self, kind: u8, a: Number, b: Number) -> Number {
        let rounding = self.rounding;
        if let (Short(a), Short(b)) = (a, b) {
            let result = match kind {
                0 => add(a, b, rounding),
                1 => multiply(a, b, rounding),
                4 => add(a, -b, rounding),
                5 => add(b, -a, rounding),
                6 => divide(a, b, rounding),
                _ => divide(b, a, rounding),
            };
            if let Some(result) = result {
                return Short(result)
            }
        }
        let (a, b) = (a.long(), b.long());
        Number::from_long(match kind {
            0 => a.add(b, rounding),
            1 => a.mul(b, rounding),
            4 => a.sub(b, rounding),
            5 => b.sub(a, rounding),
            6 => a.div(b, rounding),
            _ => b.div(a, rounding),
        })
    }

    fn compare(&mut self, a: Number, b: Number) {
        self.condition = match a.compare(b) {
            None => UNORDERED,
            Some(Ordering::Less) => BELOW,
            Some(Ordering::Equal) => EQUAL,
            Some(Ordering::Greater) => 0,
        };
    }

    /// One of the eight calculations with the number on top, and another
    pub fn with_top(&mut self, kind: u8, other: Number) {
        let top = self.get(0);
        if let 2 | 3 = kind {
            self.compare(top, other);
            if kind == 3 {
                self.drop_top();
            }
        } else {
            let result = self.calculate(kind, top, other);
            self.set(0, result);
        }
    }

    pub fn with_top_register(&mut self, kind: u8, n: usize) {
        self.with_top(kind, self.get(n));
    }

    /// The same, but the other register gets the result. (There are no comparisons among these, and the kinds of
    /// subtractions and divisions are the other way round.)
    pub fn to_register(&mut self, kind: u8, n: usize) {
        let result = self.calculate(if kind < 2 { kind } else { kind ^ 1 }, self.get(n), self.get(0));
        self.set(n, result);
    }

    /// What kind of number is on top
    fn examine(&mut self) {
        let value = self.get(0).long();
        let kind = if value.is_nan() {
            0x100
        } else if value.is_infinite() {
            0x500
        } else if value.is_zero() {
            0x4000
        } else if value.is_denormal() {
            0x4400
        } else {
            0x400
        };
        self.condition = kind | u16::from(value.negative()) << 9;
    }

    fn save_environment(&self) -> [u8; 28] {
        let mut out = [0; 28];
        for (i, value) in [self.control, self.status(), 0xffff].into_iter().enumerate() {
            out[4 * i..4 * i + 2].copy_from_slice(&value.to_le_bytes());
            out[4 * i + 2..4 * i + 4].copy_from_slice(&[0xff; 2]);
        }
        out
    }

    fn load_environment(&mut self, saved: &[u8]) {
        let word = |at: usize| saved.get(at..at + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]));
        self.set_control(word(0));
        self.set_status(word(4));
    }

    fn register_bytes(&self, i: usize) -> [u8; 10] {
        let value = self.get(i).long();
        let mut out = [0; 10];
        out[..8].copy_from_slice(&value.mantissa.to_le_bytes());
        out[8..].copy_from_slice(&value.head.to_le_bytes());
        out
    }

    fn set_register_bytes(&mut self, i: usize, bytes: &[u8]) {
        if bytes.len() >= 10 {
            let mantissa = u64::from_le_bytes(bytes[..8].try_into().unwrap());
            let head = u16::from_le_bytes([bytes[8], bytes[9]]);
            self.set(i, Number::from_long(F80 { mantissa, head }));
        }
    }

    /// The first 160 bytes of what fxsave stores
    pub fn fxsave(&self) -> [u8; 160] {
        let mut out = [0; 160];
        out[..2].copy_from_slice(&self.control.to_le_bytes());
        out[2..4].copy_from_slice(&self.status().to_le_bytes());
        for i in 0..8 {
            out[32 + 16 * i..42 + 16 * i].copy_from_slice(&self.register_bytes(i));
        }
        out
    }

    pub fn fxrstor(&mut self, saved: &[u8]) {
        if saved.len() < 160 {
            return
        }
        self.set_control(u16::from_le_bytes([saved[0], saved[1]]));
        self.set_status(u16::from_le_bytes([saved[2], saved[3]]));
        for i in 0..8 {
            self.set_register_bytes(i, &saved[32 + 16 * i..]);
        }
    }
}

/// A decimal number of 18 digits, two in each byte, and a byte with the sign
fn from_decimal(bytes: &[u8]) -> F80 {
    let digits = bytes[..9].iter().rev().fold(0i64, |sum, b| sum * 100 + i64::from(b >> 4) * 10 + i64::from(b & 15));
    let value = F80::from_i64(digits);
    if bytes[9] >> 7 != 0 {
        value.negate()
    } else {
        value
    }
}

fn to_decimal(value: F80, mode: Mode) -> [u8; 10] {
    let mut out = [0; 10];
    match value.to_i64(mode).map(i64::unsigned_abs) {
        Some(mut left) if left < 1_000_000_000_000_000_000 => {
            for byte in &mut out[..9] {
                *byte = (left % 10) as u8 | ((left / 10 % 10) as u8) << 4;
                left /= 100;
            }
            out[9] = u8::from(value.negative()) << 7;
        },
        _ => out[7..].copy_from_slice(&[0xc0, 0xff, 0xff]),
    }
    out
}

impl Cpu {
    pub(super) fn x87(&mut self, i: &Instruction) -> Flow {
        let (escape, second) = ((i.immediate >> 8) as u8, i.immediate as u8);
        if i.memory {
            self.x87_memory(i, escape)
        } else {
            self.x87_registers(escape, second)
        }
    }

    fn x87_memory(&mut self, i: &Instruction, escape: u8) -> Flow {
        let address = self.now.address(i);
        let memory = &mut self.memory;
        let fpu = &mut self.now.fpu;
        let mode = fpu.rounding.mode;
        match (escape, i.reg) {
            // Calculations with a number in memory
            (0 | 2 | 4 | 6, kind) => {
                let other = match escape {
                    0 => Number::from_f32_bits(memory.get(address)),
                    2 => Short(memory.get::<i32>(address).into()),
                    4 => Number::from_f64_bits(memory.get(address)),
                    _ => Short(memory.get::<i16>(address).into()),
                };
                if !memory.has_fault() {
                    fpu.with_top(kind, other);
                }
            },
            // Loads
            (1, 0) => fpu.push_f64(memory.get::<f32>(address).into()),
            (5, 0) => fpu.push_f64(memory.get(address)),
            (3, 0) => fpu.push_f64(memory.get::<i32>(address).into()),
            (7, 0) => fpu.push_f64(memory.get::<i16>(address).into()),
            (7, 5) => fpu.push(Number::from_long(F80::from_i64(memory.get::<u64>(address) as i64))),
            (3, 5) => {
                let (mantissa, head) = (memory.get(address), memory.get(address.wrapping_add(8)));
                fpu.push(Number::from_long(F80 { mantissa, head }));
            },
            (7, 4) => {
                let mut bytes = [0; 10];
                let saved = memory.slice(address, 10);
                bytes[..saved.len()].copy_from_slice(saved);
                fpu.push(Number::from_long(from_decimal(&bytes)));
            },
            // Stores, which mostly take the number off
            (1, 2 | 3) => memory.set(address, fpu.get(0).to_f32(mode)),
            (5, 2 | 3) => memory.set(address, fpu.get(0).to_f64(mode)),
            (3, 1..=3) => {
                let mode = if i.reg == 1 { Mode::Zero } else { mode };
                memory.set(address, fpu.get(0).to_integer(32, mode) as u32);
            },
            (7, 1..=3) => {
                let mode = if i.reg == 1 { Mode::Zero } else { mode };
                memory.set(address, fpu.get(0).to_integer(16, mode) as u16);
            },
            (5, 1) => memory.set(address, fpu.get(0).to_integer(64, Mode::Zero) as u64),
            (7, 7) => memory.set(address, fpu.get(0).to_integer(64, mode) as u64),
            (3, 7) => memory.write(address, &fpu.register_bytes(0)),
            (7, 6) => memory.write(address, &to_decimal(fpu.get(0).long(), mode)),
            // The control word and status, alone and with everything else
            (1, 5) => fpu.set_control(memory.get(address)),
            (1, 7) => memory.set(address, fpu.control),
            (5, 7) => memory.set(address, fpu.status()),
            (1, 6) => memory.write(address, &fpu.save_environment()),
            (1, 4) => fpu.load_environment(memory.slice(address, 28)),
            (5, 6) => {
                memory.write(address, &fpu.save_environment());
                for n in 0..8 {
                    memory.write(address.wrapping_add(28 + 10 * n), &fpu.register_bytes(n as usize));
                }
                *fpu = Fpu::default();
                fpu.set_control(RESET);
            },
            (5, 4) => {
                fpu.load_environment(memory.slice(address, 28));
                for n in 0..8 {
                    fpu.set_register_bytes(n as usize, memory.slice(address.wrapping_add(28 + 10 * n), 10));
                }
            },
            _ => return Flow::Fault(Fault::Instruction),
        }
        let pops = matches!((escape, i.reg), (1 | 5, 3) | (3 | 7, 1 | 3) | (5, 1) | (7, 6 | 7) | (3, 7));
        if pops && !memory.has_fault() {
            fpu.drop_top();
        }
        Flow::Next
    }

    fn x87_registers(&mut self, escape: u8, second: u8) -> Flow {
        let (kind, n) = (second >> 3 & 7, usize::from(second & 7));
        let fpu = &mut self.now.fpu;
        let (top, other) = (fpu.get(0), fpu.get(n));
        match (escape, kind) {
            (0, _) => fpu.with_top(kind, other),
            (4 | 6, 0 | 1 | 4..=7) => {
                fpu.to_register(kind, n);
                if escape == 6 {
                    fpu.drop_top();
                }
            },
            (4, 2 | 3) => fpu.with_top(kind, other),
            (6, 3) if n == 1 => {
                fpu.compare(top, other);
                fpu.drop_top();
                fpu.drop_top();
            },
            (2, 5) if n == 1 => {
                fpu.compare(top, other);
                fpu.drop_top();
                fpu.drop_top();
            },
            (5, 4) => fpu.compare(top, other),
            (5, 5) => {
                fpu.compare(top, other);
                fpu.drop_top();
            },
            (1, 0) => fpu.copy_to_top(n),
            (1, 1) => fpu.exchange(n),
            (1, 2) if n == 0 => (),
            (5, 0) => (),
            (7, 0) => fpu.drop_top(),
            (5, 2) => fpu.set(n, top),
            (5, 3) => {
                fpu.set(n, top);
                fpu.drop_top();
            },
            // Moves by the processor's own flags
            (2 | 3, 0..=3) => {
                let flag = self.now.condition([2, 4, 6, 10][usize::from(kind)]);
                if flag == (escape == 2) {
                    self.now.fpu.set(0, other);
                }
            },
            // Comparisons that set the processor's own flags
            (3 | 7, 5 | 6) => {
                let order = top.compare(other);
                if escape == 7 {
                    fpu.drop_top();
                }
                self.now.set_order(order);
            },
            (3, 4) if n == 3 => {
                fpu.set_control(RESET);
                fpu.set_status(0);
            },
            // Forgetting what went wrong, which isn't kept, and leftovers of older processors
            (3, 4) if matches!(n, 0 | 1 | 2 | 4) => (),
            (7, 4) if n == 0 => {
                let status = fpu.status();
                self.now.regs[0] = self.now.regs[0] & 0xffff_0000 | u32::from(status);
            },
            (1, _) => return self.x87_functions(second),
            _ => return Flow::Fault(Fault::Instruction),
        }
        Flow::Next
    }

    /// The instructions that only work with the top
    fn x87_functions(&mut self, second: u8) -> Flow {
        let fpu = &mut self.now.fpu;
        let (top, below) = (fpu.get(0), fpu.get(1));
        let rounding = fpu.rounding;
        // The constants are rounded as well. `up` is whether these were rounded up.
        let constant = |mantissa: u64, exponent, up: bool| {
            let mantissa = match rounding.mode {
                Mode::Up => mantissa + u64::from(!up),
                Mode::Down | Mode::Zero => mantissa - u64::from(up),
                _ => mantissa,
            };
            Number::from_long(F80::new(false, exponent, mantissa))
        };
        let set = |fpu: &mut Fpu, value: F80| fpu.set(0, Number::from_long(value));
        match second {
            0xe0 => match top {
                Short(value) => fpu.set(0, Short(-value)),
                Long(value) => fpu.set(0, Long(value.negate())),
            },
            0xe1 => match top {
                Short(value) => fpu.set(0, Short(value.abs())),
                Long(value) => fpu.set(0, Long(value.abs())),
            },
            0xe4 => fpu.compare(top, Short(0.0)),
            0xe5 => fpu.examine(),
            0xe8 => fpu.push(Short(1.0)),
            0xe9 => fpu.push(constant(0xd49a_784b_cd1b_8afe, 0x4000, false)),
            0xea => fpu.push(constant(0xb8aa_3b29_5c17_f0bc, 0x3fff, true)),
            0xeb => fpu.push(constant(0xc90f_daa2_2168_c235, 0x4000, true)),
            0xec => fpu.push(constant(0x9a20_9a84_fbcf_f799, 0x3ffd, true)),
            0xed => fpu.push(constant(0xb172_17f7_d1cf_79ac, 0x3ffe, true)),
            0xee => fpu.push(Short(0.0)),
            0xf0 => set(fpu, transcendental::exp2_minus_1(top.long())),
            0xf1 | 0xf9 => {
                let function = if second == 0xf1 { transcendental::y_log2 } else { transcendental::y_log2_plus_1 };
                fpu.drop_top();
                set(fpu, function(top.long(), below.long()));
            },
            0xf2 => match transcendental::tan(top.long()) {
                Some(value) => {
                    fpu.condition &= !INCOMPLETE;
                    set(fpu, value);
                    fpu.push(Short(1.0));
                },
                None => fpu.condition |= INCOMPLETE,
            },
            0xf3 => {
                fpu.drop_top();
                set(fpu, transcendental::atan2(below.long(), top.long()));
            },
            0xf4 => {
                let (exponent, mantissa) = top.long().extract();
                set(fpu, exponent);
                fpu.push(Number::from_long(mantissa));
            },
            0xf5 | 0xf8 => {
                let (rest, quotient) = top.long().remainder(below.long(), second == 0xf5);
                set(fpu, rest);
                fpu.condition = match quotient {
                    _ if rest.is_nan() => fpu.condition & (BELOW | EQUAL),
                    Some(q) => (q >> 2 & 1) as u16 * 0x100 | (q >> 1 & 1) as u16 * 0x4000 | (q & 1) as u16 * 0x200,
                    None => INCOMPLETE,
                };
            },
            0xf6 => fpu.top = (fpu.top + 7) & 7,
            0xf7 => fpu.top = (fpu.top + 1) & 7,
            0xfa => {
                let short = match top {
                    Short(value) if value > 0.0 && rounding == USUAL => Some(Short(value.sqrt())),
                    Short(value) => square_root(value, rounding).map(Short),
                    _ => None,
                };
                let result = short.unwrap_or_else(|| Number::from_long(top.long().sqrt(rounding)));
                fpu.set(0, result);
            },
            0xfb | 0xfe | 0xff => match transcendental::sincos(top.long()) {
                Some((sine, cosine)) => {
                    fpu.condition &= !INCOMPLETE;
                    set(fpu, if second == 0xff { cosine } else { sine });
                    if second == 0xfb {
                        fpu.push(Number::from_long(cosine));
                    }
                },
                None => fpu.condition |= INCOMPLETE,
            },
            0xfc => match top {
                Short(value) if value.is_finite() => fpu.set(0, Short(whole(value, rounding.mode))),
                _ => set(fpu, top.long().whole(rounding.mode)),
            },
            0xfd => set(fpu, top.long().scale(below.long(), rounding)),
            _ => return Flow::Fault(Fault::Instruction),
        }
        Flow::Next
    }
}
