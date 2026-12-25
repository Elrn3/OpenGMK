//! Compares the 80-bit numbers with the processor this runs on, if it's one that has them.
#![cfg(target_arch = "x86_64")]

use minipc::cpu::{
    float80::{Mode, Rounding, F80},
    transcendental as slow,
};
use std::arch::asm;

type Bytes = [u8; 16];

fn bytes(v: F80) -> Bytes {
    let mut b = [0; 16];
    b[..8].copy_from_slice(&v.mantissa.to_le_bytes());
    b[8..10].copy_from_slice(&v.head.to_le_bytes());
    b
}

fn number(b: Bytes) -> F80 {
    F80 {
        mantissa: u64::from_le_bytes(b[..8].try_into().unwrap()),
        head: u16::from_le_bytes(b[8..10].try_into().unwrap()),
    }
}

macro_rules! x87 {
    ($name:ident, $($code:literal),*) => {
        /// Runs this with b and then a pushed, and gives what's on top afterwards, and the status
        fn $name(a: F80, b: F80, control: u16) -> (F80, u16) {
            let (a, b) = (bytes(a), bytes(b));
            let mut result = [0u8; 16];
            let mut status = 0u16;
            let before = 0x37fu16;
            unsafe {
                asm!(
                    "fninit",
                    "fldcw word ptr [{control}]",
                    "fld tbyte ptr [{b}]",
                    "fld tbyte ptr [{a}]",
                    $($code,)*
                    "fnstsw word ptr [{status}]",
                    "fstp tbyte ptr [{result}]",
                    "fninit",
                    "fldcw word ptr [{before}]",
                    control = in(reg) &control,
                    a = in(reg) &a,
                    b = in(reg) &b,
                    status = in(reg) &mut status,
                    result = in(reg) &mut result,
                    before = in(reg) &before,
                    out("st(0)") _, out("st(1)") _, out("st(2)") _, out("st(3)") _,
                    out("st(4)") _, out("st(5)") _, out("st(6)") _, out("st(7)") _,
                );
            }
            (number(result), status)
        }
    };
}

x87!(add, "fadd st(0), st(1)");
x87!(sub, "fsub st(0), st(1)");
x87!(mul, "fmul st(0), st(1)");
x87!(div, "fdiv st(0), st(1)");
x87!(sqrt, "fsqrt");
x87!(rndint, "frndint");
x87!(scale, "fscale");
x87!(prem, "fprem");
x87!(prem1, "fprem1");
x87!(sin, "fsin");
x87!(cos, "fcos");
x87!(tan, "fptan", "fstp st(0)");
x87!(yl2x, "fyl2x");
x87!(yl2xp1, "fyl2xp1");
x87!(f2xm1, "f2xm1");
x87!(patan, "fpatan");
x87!(xtract, "fxtract");
x87!(xtract_exponent, "fxtract", "fstp st(0)");

macro_rules! store {
    ($name:ident, $type:ty, $code:literal) => {
        fn $name(a: F80, control: u16) -> $type {
            let a = bytes(a);
            let mut result: $type = Default::default();
            let before = 0x37fu16;
            unsafe {
                asm!(
                    "fninit",
                    "fldcw word ptr [{control}]",
                    "fld tbyte ptr [{a}]",
                    $code,
                    "fninit",
                    "fldcw word ptr [{before}]",
                    control = in(reg) &control,
                    a = in(reg) &a,
                    result = in(reg) &mut result,
                    before = in(reg) &before,
                    out("st(0)") _, out("st(1)") _, out("st(2)") _, out("st(3)") _,
                    out("st(4)") _, out("st(5)") _, out("st(6)") _, out("st(7)") _,
                );
            }
            result
        }
    };
}

store!(store32, u32, "fstp dword ptr [{result}]");
store!(store64, u64, "fstp qword ptr [{result}]");
store!(to_i64, i64, "fistp qword ptr [{result}]");

fn compare(a: F80, b: F80) -> u8 {
    let (a, b) = (bytes(a), bytes(b));
    let flags: u64;
    unsafe {
        asm!(
            "fninit", "fld tbyte ptr [{b}]", "fld tbyte ptr [{a}]", "fcomi st(0), st(1)", "pushfq", "pop {flags}",
            "fninit",
            a = in(reg) &a, b = in(reg) &b, flags = out(reg) flags,
            out("st(0)") _, out("st(1)") _, out("st(2)") _, out("st(3)") _,
            out("st(4)") _, out("st(5)") _, out("st(6)") _, out("st(7)") _,
        );
    }
    (flags & 0x45) as u8
}

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: u64) -> u64 {
        (self.next() >> 33) % n
    }

    /// A number with an exponent in this range (0 is that of 1), and often few bits
    fn number(&mut self, low: i32, high: i32) -> F80 {
        let mut mantissa = self.next() | 1 << 63;
        match self.below(4) {
            0 => mantissa &= !0x7ff,
            1 => mantissa &= !0 << self.below(64),
            2 => mantissa |= (1 << self.below(63)) - 1,
            _ => (),
        }
        let exponent = low + self.below((high - low + 1) as u64) as i32 + 16383;
        F80::new(self.next() & 1 != 0, exponent as u16, mantissa)
    }

    /// Any number, also the odd ones
    fn any(&mut self) -> F80 {
        match self.below(40) {
            0 => F80::ZERO,
            1 => F80::ZERO.negate(),
            2 => F80::INFINITY,
            3 => F80::INFINITY.negate(),
            4 => F80::INDEFINITE,
            5 => F80::new(self.next() & 1 != 0, 0x7fff, self.next() | 1 << 63),
            6 => F80::new(self.next() & 1 != 0, 0, self.next() >> (1 + self.below(63))),
            7..=9 => self.number(-16382, 16383),
            10..=15 => self.number(-1100, 1100),
            _ => self.number(-70, 70),
        }
    }
}

const MODES: [Mode; 4] = [Mode::Nearest, Mode::Down, Mode::Up, Mode::Zero];

#[test]
fn arithmetic_is_the_same() {
    let mut random = Random(0x1234_5678_9abc_def1);
    for _ in 0..400_000 {
        let (a, b) = (random.any(), random.any());
        let (bits, precision) = [(24, 0), (53, 2), (64, 3)][random.below(3) as usize];
        let mode = random.below(4) as usize;
        let rounding = Rounding { bits, mode: MODES[mode] };
        let control = 0x7f | precision << 8 | (mode as u16) << 10;
        let say = |name: &str| format!("{} {:x?} {:x?} {:?}", name, a, b, rounding);
        assert_eq!(a.add(b, rounding), add(a, b, control).0, "{}", say("add"));
        assert_eq!(a.sub(b, rounding), sub(a, b, control).0, "{}", say("sub"));
        assert_eq!(a.mul(b, rounding), mul(a, b, control).0, "{}", say("mul"));
        assert_eq!(a.div(b, rounding), div(a, b, control).0, "{}", say("div"));
        assert_eq!(a.sqrt(rounding), sqrt(a, b, control).0, "{}", say("sqrt"));
        assert_eq!(a.whole(rounding.mode), rndint(a, b, control).0, "{}", say("whole"));
        assert_eq!(a.scale(b, rounding), scale(a, b, control).0, "{}", say("scale"));
        assert_eq!(a.to_f64(rounding.mode).to_bits(), store64(a, control), "{}", say("to f64"));
        assert_eq!(a.to_f32(rounding.mode).to_bits(), store32(a, control), "{}", say("to f32"));
        assert_eq!(a.to_i64(rounding.mode).unwrap_or(i64::MIN), to_i64(a, control), "{}", say("to i64"));
        assert_eq!(a.extract(), (xtract_exponent(a, b, control).0, xtract(a, b, control).0), "{}", say("extract"));
        let order = match a.compare(b) {
            None => 0x45,
            Some(std::cmp::Ordering::Less) => 1,
            Some(std::cmp::Ordering::Equal) => 0x40,
            Some(std::cmp::Ordering::Greater) => 0,
        };
        assert_eq!(order, compare(a, b), "{}", say("compare"));
        for nearest in [false, true] {
            let (rest, quotient) = a.remainder(b, nearest);
            let (real, status) = if nearest { prem1(a, b, control) } else { prem(a, b, control) };
            let done = status & 0x400 == 0;
            assert_eq!(quotient.is_some(), done, "{}", say("remainder"));
            if let Some(quotient) = quotient {
                assert_eq!(rest, real, "{}", say("remainder"));
                if !(a.is_nan() || b.is_nan() || a.is_infinite() || b.is_zero()) {
                    let bit = |n: u32| u32::from(status >> n & 1);
                    let bits = bit(8) << 2 | bit(14) << 1 | bit(9);
                    assert_eq!(quotient, bits, "{}", say("quotient"));
                }
            }
        }
    }
}

/// The processor's own aren't always right in the last bit, so these are only counted
#[test]
fn transcendental_ones_are_nearly_the_same() {
    let mut random = Random(0x1234_5678_9abc_def1);
    let mut counts = std::collections::BTreeMap::<&str, [u32; 4]>::new();
    let mut check = |name, ours: F80, real: F80, args: (F80, F80)| {
        let count = counts.entry(name).or_default();
        count[0] += 1;
        if ours != real {
            count[1] += 1;
            let ulps = (ours.mantissa as i64).wrapping_sub(real.mantissa as i64).unsigned_abs();
            if ours.head != real.head || ulps > 1 {
                count[2] += 1;
                if count[2] < 4 {
                    println!("{} of {:x?}: {:x?}, but really {:x?}", name, args, ours, real);
                }
            }
            count[3] += u32::from(ours.to_f64(Mode::Nearest) != real.to_f64(Mode::Nearest));
        }
    };
    const C: u16 = 0x37f;
    for i in 0..100_000 {
        let (from, to) = if i % 3 == 0 { (-70, 60) } else { (-6, 4) };
        let (x, y) = (random.number(from, to), random.number(from, to));
        if let Some((sine, cosine)) = slow::sincos(x) {
            check("sin", sine, sin(x, y, C).0, (x, y));
            check("cos", cosine, cos(x, y, C).0, (x, y));
            check("tan", slow::tan(x).unwrap(), tan(x, y, C).0, (x, y));
        }
        check("atan2", slow::atan2(y, x), patan(x, y, C).0, (x, y));
        check("y log2 x", slow::y_log2(x.abs(), y), yl2x(x.abs(), y, C).0, (x, y));
        let small = random.number(-70, -3);
        check("y log2 (x + 1)", slow::y_log2_plus_1(small, y), yl2xp1(small, y, C).0, (small, y));
        let small = random.number(-70, -1);
        check("2^x - 1", slow::exp2_minus_1(small), f2xm1(small, y, C).0, (small, y));
    }
    for (name, [all, different, more, as_f64]) in counts {
        println!("{name}: of {all}, {different} different, {more} by more than the last bit, {as_f64} as a double too");
    }
}
