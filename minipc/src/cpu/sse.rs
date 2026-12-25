//! SSE and SSE2: eight registers of 128 bits, with one or more numbers in each.

use super::{
    decode::Instruction,
    float80::{Mode, Rounding, F80},
    fpu::whole,
    Cpu, Fault, Flow, UNUSUAL,
};

/// A register's contents, the lower half first
pub type Vector = [u64; 2];

const PACKED_SINGLE: u32 = 0;
const PACKED_DOUBLE: u32 = 1;
const SINGLE: u32 = 2;
const DOUBLE: u32 = 3;

const LOW: u64 = 0xffff_ffff;

/// What's in a register, as numbers of one kind
trait Lanes: Copy {
    fn split(v: Vector) -> Self;
    fn join(self) -> Vector;
}

macro_rules! lanes {
    ($type:ty, $count:expr) => {
        impl Lanes for [$type; $count] {
            fn split(v: Vector) -> Self {
                const SIZE: usize = 16 / $count;
                let mut bytes = [0; 16];
                bytes[..8].copy_from_slice(&v[0].to_le_bytes());
                bytes[8..].copy_from_slice(&v[1].to_le_bytes());
                std::array::from_fn(|i| <$type>::from_le_bytes(bytes[SIZE * i..SIZE * (i + 1)].try_into().unwrap()))
            }

            fn join(self) -> Vector {
                const SIZE: usize = 16 / $count;
                let mut bytes = [0; 16];
                for (i, value) in self.into_iter().enumerate() {
                    bytes[SIZE * i..SIZE * (i + 1)].copy_from_slice(&value.to_le_bytes());
                }
                [
                    u64::from_le_bytes(bytes[..8].try_into().unwrap()),
                    u64::from_le_bytes(bytes[8..].try_into().unwrap()),
                ]
            }
        }
    };
}

lanes!(u8, 16);
lanes!(i8, 16);
lanes!(u16, 8);
lanes!(i16, 8);
lanes!(u32, 4);
lanes!(i32, 4);
lanes!(f32, 4);
lanes!(f64, 2);

/// Works two registers' lanes out pair by pair
fn zip<T: Copy, const N: usize>(a: Vector, b: Vector, f: impl Fn(T, T) -> T) -> Vector
where
    [T; N]: Lanes,
{
    let (a, b) = (<[T; N]>::split(a), <[T; N]>::split(b));
    std::array::from_fn::<T, N, _>(|i| f(a[i], b[i])).join()
}

/// Lanes from the lower or upper halves of two registers in turns
fn interleave<T: Copy, const N: usize>(a: Vector, b: Vector, upper: bool) -> Vector
where
    [T; N]: Lanes,
{
    let (a, b) = (<[T; N]>::split(a), <[T; N]>::split(b));
    let first = if upper { N / 2 } else { 0 };
    std::array::from_fn::<T, N, _>(|i| if i % 2 == 0 { a[first + i / 2] } else { b[first + i / 2] }).join()
}

/// Floating point numbers of either size
pub trait Float: Copy + PartialOrd {
    fn is_nan(self) -> bool;
    /// Makes a signalling NaN quiet
    fn quiet(self) -> Self;
    /// What invalid calculations give: a NaN with its sign set. (Other processors than x86 make it without.)
    fn indefinite() -> Self;
    fn sqrt(self) -> Self;
    fn plus(self, other: Self) -> Self;
    fn minus(self, other: Self) -> Self;
    fn times(self, other: Self) -> Self;
    fn over(self, other: Self) -> Self;
    fn exact(self) -> F80;
    fn rounded(value: F80, mode: Mode) -> Self;
    /// The same if it's a number that's too small for all its bits, or else None
    fn tiny_to_zero(self) -> Option<Self>;
}

macro_rules! float {
    ($type:ty, $quiet:expr, $indefinite:expr, $rounded:ident) => {
        impl Float for $type {
            fn is_nan(self) -> bool {
                self.is_nan()
            }

            fn quiet(self) -> Self {
                Self::from_bits(self.to_bits() | $quiet)
            }

            fn indefinite() -> Self {
                Self::from_bits($indefinite)
            }

            fn sqrt(self) -> Self {
                self.sqrt()
            }

            fn plus(self, other: Self) -> Self {
                self + other
            }

            fn minus(self, other: Self) -> Self {
                self - other
            }

            fn times(self, other: Self) -> Self {
                self * other
            }

            fn over(self, other: Self) -> Self {
                self / other
            }

            fn exact(self) -> F80 {
                F80::from_f64(self.into())
            }

            fn rounded(value: F80, mode: Mode) -> Self {
                value.$rounded(mode)
            }

            fn tiny_to_zero(self) -> Option<Self> {
                (self.is_subnormal()).then(|| (0.0 as Self).copysign(self))
            }
        }
    };
}

float!(f32, 1 << 22, 0xffc0_0000, to_f32);
float!(f64, 1 << 51, 0xfff8_0000_0000_0000, to_f64);

/// The NaN that x86 processors give for a calculation with these numbers that has none for its result
#[cold]
#[inline(never)]
pub fn nan_of<F: Float>(a: F, b: F) -> F {
    if a.is_nan() {
        a.quiet()
    } else if b.is_nan() {
        b.quiet()
    } else {
        F::indefinite()
    }
}

/// The bits of mxcsr that make tiny numbers count as zero, in what comes in and what comes out
const TINY_IN: u32 = 1 << 6;
const TINY_OUT: u32 = 1 << 15;

/// How mxcsr says that results are rounded
fn mode(mxcsr: u32) -> Mode {
    [Mode::Nearest, Mode::Down, Mode::Up, Mode::Zero][(mxcsr >> 13 & 3) as usize]
}

/// The calculations with two numbers, by the last bits of their opcodes
fn calculate<F: Float>(mxcsr: u32, opcode: u8, a: F, b: F) -> F {
    if mxcsr & UNUSUAL != 0 {
        return calculate_carefully(mxcsr, opcode, a, b)
    }
    let result = match opcode {
        0x51 => b.sqrt(),
        0x58 => a.plus(b),
        0x59 => a.times(b),
        0x5c => a.minus(b),
        // The second one is taken if either is NaN, or if they're the same
        0x5d => return if a < b { a } else { b },
        0x5e => a.over(b),
        _ => return if a > b { a } else { b },
    };
    if result.is_nan() {
        nan_of(if opcode == 0x51 { b } else { a }, b)
    } else {
        result
    }
}

/// The same with any way of rounding
#[cold]
fn calculate_carefully<F: Float>(mxcsr: u32, opcode: u8, a: F, b: F) -> F {
    let (a, b) = (seen(mxcsr, a), seen(mxcsr, b));
    let odd = Rounding { bits: 64, mode: Mode::Odd };
    let usual = calculate(0, opcode, a, b);
    if usual.is_nan() || matches!(opcode, 0x5d | 0x5f) {
        return usual
    }
    let (x, y) = (a.exact(), b.exact());
    let mode = mode(mxcsr);
    let result = match opcode {
        0x51 => y.sqrt(odd),
        // (Whether a sum that is zero is negative depends on the way of rounding)
        0x58 if x.negate() == y => F80::ZERO.with_sign(mode == Mode::Down),
        0x5c if x == y => F80::ZERO.with_sign(mode == Mode::Down),
        0x58 => x.add(y, odd),
        0x59 => x.mul(y, odd),
        0x5c => x.sub(y, odd),
        _ => x.div(y, odd),
    };
    let result = F::rounded(result, mode);
    if mxcsr & TINY_OUT != 0 {
        result.tiny_to_zero().unwrap_or(result)
    } else {
        result
    }
}

/// A number as calculations see it: tiny ones may count as zero
fn seen<F: Float>(mxcsr: u32, value: F) -> F {
    match value.tiny_to_zero() {
        Some(zero) if mxcsr & TINY_IN != 0 => zero,
        _ => value,
    }
}

/// Rounds a number to 32 bits
fn to_single(mxcsr: u32, value: f64) -> f32 {
    if mxcsr & UNUSUAL == 0 {
        return value as f32
    }
    let result = seen(mxcsr, value).exact().to_f32(mode(mxcsr));
    match result.tiny_to_zero() {
        Some(zero) if mxcsr & TINY_OUT != 0 => zero,
        _ => result,
    }
}

fn compares<F: Float>(mxcsr: u32, kind: u8, a: F, b: F) -> bool {
    let (a, b) = (seen(mxcsr, a), seen(mxcsr, b));
    let holds = match kind & 3 {
        0 => a == b,
        1 => a < b,
        2 => a <= b,
        _ => a.is_nan() || b.is_nan(),
    };
    holds != (kind & 4 != 0)
}

/// A whole number of 32 bits, or the lowest one if it doesn't fit
pub fn to_i32(value: f64, mode: Mode) -> i32 {
    let value = whole(value, mode);
    if (-2147483648.0..2147483648.0).contains(&value) {
        value as i32
    } else {
        i32::MIN
    }
}

/// Shifts lanes, or the whole register by bytes, by the number and kind of the instructions with a fixed distance
fn shift(opcode: u8, kind: u8, v: Vector, by: u64) -> Vector {
    let n = by.min(255) as u32;
    let whole = u128::from(v[0]) | u128::from(v[1]) << 64;
    let halves = |v: u128| [v as u64, (v >> 64) as u64];
    match (opcode, kind) {
        (0x71, 2) => <[u16; 8]>::split(v).map(|x| x.checked_shr(n).unwrap_or(0)).join(),
        (0x71, 4) => <[i16; 8]>::split(v).map(|x| x >> n.min(15)).join(),
        (0x71, 6) => <[u16; 8]>::split(v).map(|x| x.checked_shl(n).unwrap_or(0)).join(),
        (0x72, 2) => <[u32; 4]>::split(v).map(|x| x.checked_shr(n).unwrap_or(0)).join(),
        (0x72, 4) => <[i32; 4]>::split(v).map(|x| x >> n.min(31)).join(),
        (0x72, 6) => <[u32; 4]>::split(v).map(|x| x.checked_shl(n).unwrap_or(0)).join(),
        (0x73, 2) => v.map(|x| x.checked_shr(n).unwrap_or(0)),
        (0x73, 6) => v.map(|x| x.checked_shl(n).unwrap_or(0)),
        (0x73, 3) => halves(whole.checked_shr(8 * n).unwrap_or(0)),
        (0x73, 7) => halves(whole.checked_shl(8 * n).unwrap_or(0)),
        _ => v,
    }
}

impl Cpu {
    pub(super) fn sse(&mut self, i: &Instruction) -> Flow {
        let (prefix, opcode) = (i.immediate >> 8, i.immediate as u8);
        let address = if i.memory { self.now.address(i) } else { 0 };
        let (reg, rm) = (usize::from(i.reg), usize::from(i.rm));
        let old = self.now.xmm[reg];
        let mxcsr = self.now.mxcsr;
        // What's in memory is only read when it's needed, and only as much of it as the instruction reads
        macro_rules! whole {
            () => {
                if i.memory {
                    [self.memory.u64(address), self.memory.u64(address.wrapping_add(8))]
                } else {
                    self.now.xmm[rm]
                }
            };
        }
        macro_rules! half {
            () => {
                if i.memory {
                    self.memory.u64(address)
                } else {
                    self.now.xmm[rm][0]
                }
            };
        }
        macro_rules! quarter {
            () => {
                if i.memory {
                    self.memory.u32(address)
                } else {
                    self.now.xmm[rm][0] as u32
                }
            };
        }
        let with_low_quarter = |v: u32| [old[0] & !LOW | u64::from(v), old[1]];
        let result = match opcode {
            // Moves
            0x10 => match prefix {
                SINGLE if i.memory => [u64::from(quarter!()), 0],
                SINGLE => with_low_quarter(quarter!()),
                DOUBLE if i.memory => [half!(), 0],
                DOUBLE => [half!(), old[1]],
                _ => whole!(),
            },
            0x28 | 0x6f if opcode == 0x28 || prefix != 0 => whole!(),
            0x11 | 0x29 | 0x2b | 0x7f | 0xe7 if !matches!((opcode, prefix), (0x7f | 0xe7, 0)) => {
                match (prefix, i.memory) {
                    (SINGLE, true) if opcode == 0x11 => self.memory.set(address, old[0] as u32),
                    (DOUBLE, true) if opcode == 0x11 => self.memory.set(address, old[0]),
                    (_, true) => {
                        self.memory.set(address, old[0]);
                        self.memory.set(address.wrapping_add(8), old[1]);
                    },
                    (SINGLE, false) if opcode == 0x11 => {
                        let target = &mut self.now.xmm[rm];
                        target[0] = target[0] & !LOW | old[0] & LOW;
                    },
                    (DOUBLE, false) if opcode == 0x11 => self.now.xmm[rm][0] = old[0],
                    (_, false) => self.now.xmm[rm] = old,
                }
                return Flow::Next
            },
            0x12 if i.memory => [half!(), old[1]],
            0x12 => [self.now.xmm[rm][1], old[1]],
            0x13 | 0xd6 if i.memory => {
                self.memory.set(address, old[0]);
                return Flow::Next
            },
            0xd6 => {
                self.now.xmm[rm] = [old[0], 0];
                return Flow::Next
            },
            0x16 => [old[0], half!()],
            0x17 => {
                self.memory.set(address, old[1]);
                return Flow::Next
            },
            0x6e if prefix != 0 => [u64::from(if i.memory { self.memory.u32(address) } else { self.now.regs[rm] }), 0],
            0x7e if prefix == SINGLE => [half!(), 0],
            0x7e if prefix != 0 => {
                if i.memory {
                    self.memory.set(address, old[0] as u32);
                } else {
                    self.now.regs[rm] = old[0] as u32;
                }
                return Flow::Next
            },
            0xc3 => {
                self.memory.set(address, self.now.regs[reg]);
                return Flow::Next
            },
            0x50 => {
                let v = self.now.xmm[rm];
                self.now.regs[reg] = if prefix == PACKED_DOUBLE {
                    (v[0] >> 63 | v[1] >> 63 << 1) as u32
                } else {
                    <[u32; 4]>::split(v).iter().enumerate().fold(0, |bits, (n, v)| bits | v >> 31 << n)
                };
                return Flow::Next
            },
            0xd7 => {
                let v = <[u8; 16]>::split(self.now.xmm[rm]);
                self.now.regs[reg] = v.iter().enumerate().fold(0, |bits, (n, v)| bits | u32::from(v >> 7) << n);
                return Flow::Next
            },

            // Calculations
            0x51 | 0x58 | 0x59 | 0x5c..=0x5f => match prefix {
                PACKED_SINGLE => zip::<f32, 4>(old, whole!(), |a, b| calculate(mxcsr, opcode, a, b)),
                PACKED_DOUBLE => zip::<f64, 2>(old, whole!(), |a, b| calculate(mxcsr, opcode, a, b)),
                SINGLE => {
                    let (a, b) = (f32::from_bits(old[0] as u32), f32::from_bits(quarter!()));
                    with_low_quarter(calculate(mxcsr, opcode, a, b).to_bits())
                },
                _ => [calculate(mxcsr, opcode, f64::from_bits(old[0]), f64::from_bits(half!())).to_bits(), old[1]],
            },
            0x52 | 0x53 => {
                // Processors only give about 12 bits of these, and not all the same ones. These are exact.
                let f = |v: f32| if opcode == 0x52 { 1.0 / v.sqrt() } else { 1.0 / v };
                if prefix == SINGLE {
                    with_low_quarter(f(f32::from_bits(quarter!())).to_bits())
                } else {
                    <[f32; 4]>::split(whole!()).map(f).join()
                }
            },
            0x54 | 0xdb => zip::<u32, 4>(old, whole!(), |a, b| a & b),
            0x55 | 0xdf => zip::<u32, 4>(old, whole!(), |a, b| !a & b),
            0x56 | 0xeb => zip::<u32, 4>(old, whole!(), |a, b| a | b),
            0x57 | 0xef => zip::<u32, 4>(old, whole!(), |a, b| a ^ b),
            0xc2 => {
                let yes = |yes: bool| if yes { u32::MAX } else { 0 };
                match prefix {
                    PACKED_SINGLE => {
                        zip::<f32, 4>(old, whole!(), |a, b| f32::from_bits(yes(compares(mxcsr, i.kind, a, b))))
                    },
                    PACKED_DOUBLE => {
                        let b = whole!();
                        std::array::from_fn(|n| {
                            let holds = compares(mxcsr, i.kind, f64::from_bits(old[n]), f64::from_bits(b[n]));
                            if holds { u64::MAX } else { 0 }
                        })
                    },
                    SINGLE => {
                        let (a, b) = (f32::from_bits(old[0] as u32), f32::from_bits(quarter!()));
                        with_low_quarter(yes(compares(mxcsr, i.kind, a, b)))
                    },
                    _ => {
                        let holds = compares(mxcsr, i.kind, f64::from_bits(old[0]), f64::from_bits(half!()));
                        [if holds { u64::MAX } else { 0 }, old[1]]
                    },
                }
            },
            0x2e | 0x2f => {
                let order = if prefix == PACKED_DOUBLE {
                    seen(mxcsr, f64::from_bits(old[0])).partial_cmp(&seen(mxcsr, f64::from_bits(half!())))
                } else {
                    seen(mxcsr, f32::from_bits(old[0] as u32)).partial_cmp(&seen(mxcsr, f32::from_bits(quarter!())))
                };
                self.now.set_order(order);
                return Flow::Next
            },

            // Conversions
            0x2a if prefix >= SINGLE => {
                let number = if i.memory { self.memory.u32(address) } else { self.now.regs[rm] } as i32;
                if prefix == SINGLE {
                    with_low_quarter(to_single(mxcsr, number.into()).to_bits())
                } else {
                    [f64::from(number).to_bits(), old[1]]
                }
            },
            0x2c | 0x2d if prefix >= SINGLE => {
                let number = if prefix == SINGLE {
                    f64::from(seen(mxcsr, f32::from_bits(quarter!())))
                } else {
                    seen(mxcsr, f64::from_bits(half!()))
                };
                let mode = if opcode == 0x2c { Mode::Zero } else { mode(mxcsr) };
                self.now.regs[reg] = to_i32(number, mode) as u32;
                return Flow::Next
            },
            0x5a => match prefix {
                PACKED_SINGLE => {
                    let v = half!();
                    [v as u32, (v >> 32) as u32].map(|v| f64::from(seen(mxcsr, f32::from_bits(v))).to_bits())
                },
                PACKED_DOUBLE => {
                    let [a, b] = <[f64; 2]>::split(whole!()).map(|v| u64::from(to_single(mxcsr, v).to_bits()));
                    [a | b << 32, 0]
                },
                SINGLE => [f64::from(seen(mxcsr, f32::from_bits(quarter!()))).to_bits(), old[1]],
                _ => with_low_quarter(to_single(mxcsr, f64::from_bits(half!())).to_bits()),
            },
            0x5b => {
                let v = whole!();
                if prefix == PACKED_SINGLE {
                    <[i32; 4]>::split(v).map(|v| to_single(mxcsr, v.into())).join()
                } else {
                    let mode = if prefix == SINGLE { Mode::Zero } else { mode(mxcsr) };
                    <[f32; 4]>::split(v).map(|v| to_i32(seen(mxcsr, v).into(), mode)).join()
                }
            },
            0xe6 if prefix == SINGLE => {
                let v = half!();
                [v as u32, (v >> 32) as u32].map(|v| f64::from(v as i32).to_bits())
            },
            0xe6 => {
                let mode = if prefix == PACKED_DOUBLE { Mode::Zero } else { mode(mxcsr) };
                let [a, b] = <[f64; 2]>::split(whole!()).map(|v| u64::from(to_i32(seen(mxcsr, v), mode) as u32));
                [a | b << 32, 0]
            },

            // Putting lanes elsewhere
            0x14 | 0x15 | 0x62 | 0x6a if prefix == PACKED_SINGLE || opcode >= 0x60 => {
                interleave::<u32, 4>(old, whole!(), matches!(opcode, 0x15 | 0x6a))
            },
            0x14 | 0x6c => [old[0], whole!()[0]],
            0x15 | 0x6d => [old[1], whole!()[1]],
            0x60 | 0x68 => interleave::<u8, 16>(old, whole!(), opcode == 0x68),
            0x61 | 0x69 => interleave::<u16, 8>(old, whole!(), opcode == 0x69),
            0x63 | 0x67 => {
                let (a, b) = (<[i16; 8]>::split(old), <[i16; 8]>::split(whole!()));
                let narrow = |v: i16| if opcode == 0x63 { v.clamp(-128, 127) as u8 } else { v.clamp(0, 255) as u8 };
                std::array::from_fn::<u8, 16, _>(|n| narrow(if n < 8 { a[n] } else { b[n - 8] })).join()
            },
            0x6b => {
                let (a, b) = (<[i32; 4]>::split(old), <[i32; 4]>::split(whole!()));
                let narrow = |v: i32| v.clamp(-32768, 32767) as i16;
                std::array::from_fn::<i16, 8, _>(|n| narrow(if n < 4 { a[n] } else { b[n - 4] })).join()
            },
            0x70 if prefix != 0 => {
                let v = whole!();
                let pick = |n: usize| usize::from(i.kind >> (2 * n) & 3);
                if prefix == PACKED_DOUBLE {
                    let v = <[u32; 4]>::split(v);
                    std::array::from_fn::<u32, 4, _>(|n| v[pick(n)]).join()
                } else {
                    let v = <[u16; 8]>::split(v);
                    let upper = prefix == SINGLE;
                    std::array::from_fn::<u16, 8, _>(|n| match (n >= 4, upper) {
                        (true, true) => v[4 + pick(n - 4)],
                        (false, false) => v[pick(n)],
                        _ => v[n],
                    })
                    .join()
                }
            },
            0xc4 => {
                let word = if i.memory { self.memory.u16(address) } else { self.now.regs[rm] as u16 };
                let mut v = <[u16; 8]>::split(old);
                v[usize::from(i.kind & 7)] = word;
                v.join()
            },
            0xc5 => {
                self.now.regs[reg] = <[u16; 8]>::split(self.now.xmm[rm])[usize::from(i.kind & 7)].into();
                return Flow::Next
            },
            0xc6 if prefix == PACKED_DOUBLE => {
                let v = whole!();
                [old[usize::from(i.kind & 1)], v[usize::from(i.kind >> 1 & 1)]]
            },
            0xc6 => {
                let (a, b) = (<[u32; 4]>::split(old), <[u32; 4]>::split(whole!()));
                let pick = |n: usize| usize::from(i.kind >> (2 * n) & 3);
                [a[pick(0)], a[pick(1)], b[pick(2)], b[pick(3)]].join()
            },

            // Whole numbers
            0x71..=0x73 if prefix != 0 => {
                self.now.xmm[rm] = shift(opcode, i.reg, self.now.xmm[rm], i.kind.into());
                return Flow::Next
            },
            0xd1..=0xd3 | 0xe1 | 0xe2 | 0xf1..=0xf3 if prefix != 0 => {
                let kind = match opcode >> 4 {
                    0xd => 2,
                    0xe => 4,
                    _ => 6,
                };
                shift(0x70 | opcode & 15, kind, old, whole!()[0])
            },
            _ if prefix != PACKED_DOUBLE => return Flow::Fault(Fault::Instruction),
            0x64 => zip::<i8, 16>(old, whole!(), |a, b| -i8::from(a > b)),
            0x65 => zip::<i16, 8>(old, whole!(), |a, b| -i16::from(a > b)),
            0x66 => zip::<i32, 4>(old, whole!(), |a, b| -i32::from(a > b)),
            0x74 => zip::<i8, 16>(old, whole!(), |a, b| -i8::from(a == b)),
            0x75 => zip::<i16, 8>(old, whole!(), |a, b| -i16::from(a == b)),
            0x76 => zip::<i32, 4>(old, whole!(), |a, b| -i32::from(a == b)),
            0xd4 | 0xfb => {
                let v = whole!();
                std::array::from_fn(|n| {
                    if opcode == 0xd4 { old[n].wrapping_add(v[n]) } else { old[n].wrapping_sub(v[n]) }
                })
            },
            0xd5 => zip::<i16, 8>(old, whole!(), i16::wrapping_mul),
            0xe4 => zip::<u16, 8>(old, whole!(), |a, b| (u32::from(a) * u32::from(b) >> 16) as u16),
            0xe5 => zip::<i16, 8>(old, whole!(), |a, b| (i32::from(a) * i32::from(b) >> 16) as i16),
            0xd8 => zip::<u8, 16>(old, whole!(), u8::saturating_sub),
            0xd9 => zip::<u16, 8>(old, whole!(), u16::saturating_sub),
            0xda => zip::<u8, 16>(old, whole!(), u8::min),
            0xdc => zip::<u8, 16>(old, whole!(), u8::saturating_add),
            0xdd => zip::<u16, 8>(old, whole!(), u16::saturating_add),
            0xde => zip::<u8, 16>(old, whole!(), u8::max),
            0xe0 => zip::<u8, 16>(old, whole!(), |a, b| ((u16::from(a) + u16::from(b) + 1) >> 1) as u8),
            0xe3 => zip::<u16, 8>(old, whole!(), |a, b| ((u32::from(a) + u32::from(b) + 1) >> 1) as u16),
            0xe8 => zip::<i8, 16>(old, whole!(), i8::saturating_sub),
            0xe9 => zip::<i16, 8>(old, whole!(), i16::saturating_sub),
            0xea => zip::<i16, 8>(old, whole!(), i16::min),
            0xec => zip::<i8, 16>(old, whole!(), i8::saturating_add),
            0xed => zip::<i16, 8>(old, whole!(), i16::saturating_add),
            0xee => zip::<i16, 8>(old, whole!(), i16::max),
            0xf4 => {
                let v = whole!();
                std::array::from_fn(|n| (old[n] & LOW) * (v[n] & LOW))
            },
            0xf5 => {
                let (a, b) = (<[i16; 8]>::split(old), <[i16; 8]>::split(whole!()));
                let product = |n: usize| i32::from(a[n]) * i32::from(b[n]);
                std::array::from_fn::<i32, 4, _>(|n| product(2 * n).wrapping_add(product(2 * n + 1))).join()
            },
            0xf6 => {
                let (a, b) = (<[u8; 16]>::split(old), <[u8; 16]>::split(whole!()));
                let sum = |from: usize| (from..from + 8).map(|n| u64::from(a[n].abs_diff(b[n]))).sum();
                [sum(0), sum(8)]
            },
            0xf8 => zip::<u8, 16>(old, whole!(), u8::wrapping_sub),
            0xf9 => zip::<u16, 8>(old, whole!(), u16::wrapping_sub),
            0xfa => zip::<u32, 4>(old, whole!(), u32::wrapping_sub),
            0xfc => zip::<u8, 16>(old, whole!(), u8::wrapping_add),
            0xfd => zip::<u16, 8>(old, whole!(), u16::wrapping_add),
            0xfe => zip::<u32, 4>(old, whole!(), u32::wrapping_add),
            _ => return Flow::Fault(Fault::Instruction),
        };
        // (With a bad address, the register stays as it was)
        if !self.memory.has_fault() {
            self.now.xmm[reg] = result;
        }
        Flow::Next
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lanes() {
        let v = [0x0706_0504_0302_0100, 0x0f0e_0d0c_0b0a_0908];
        assert_eq!(<[u8; 16]>::split(v)[9], 9);
        assert_eq!(<[u16; 8]>::split(v).join(), v);
        let zero = [0; 2];
        assert_eq!(interleave::<u8, 16>(v, zero, false), [0x0003_0002_0001_0000, 0x0007_0006_0005_0004]);
        assert_eq!(interleave::<u32, 4>(v, zero, true), [0x0b0a_0908, 0x0f0e_0d0c]);
        assert_eq!(shift(0x73, 3, v, 9), [0x0f0e_0d0c_0b0a_09, 0]);
        assert_eq!(zip::<i16, 8>([0x7fff, 0], [1, 0], i16::saturating_add)[0], 0x7fff);
        assert_eq!(to_i32(-2.5, Mode::Nearest), -2);
        assert_eq!(to_i32(3e9, Mode::Zero), i32::MIN);
    }

    #[test]
    fn nans_like_x86() {
        assert_eq!(calculate(0, 0x5e, 0.0f64, 0.0).to_bits(), 0xfff8_0000_0000_0000);
        assert_eq!(calculate(0, 0x5d, f32::NAN, 1.0), 1.0);
        assert!(calculate(0, 0x5d, 1.0, f32::NAN).is_nan());
    }
}
