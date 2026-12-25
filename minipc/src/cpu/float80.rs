//! The 80-bit floating point numbers of the x87 (the old floating point part of every PC's processor), which no other
//! processor has. Microsoft's runtime library works out powers, logarithms and some more with them, and rounding the
//! last digit differently there would show in games.

/// How results are rounded
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Nearest,
    Down,
    Up,
    Zero,
    /// Towards zero, but if anything is lost, the last bit is set. Numbers like that can be rounded again to fewer bits
    /// without the result being different from rounding only once.
    Odd,
}

/// How exact results are, and how they're rounded
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rounding {
    /// 24, 53 or 64 bits
    pub bits: u32,
    pub mode: Mode,
}

pub const NEAREST: Rounding = Rounding { bits: 64, mode: Mode::Nearest };

/// A number: the mantissa has the leading one written out, and the head has the sign and an exponent that's 16383 more
/// than it means
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct F80 {
    pub mantissa: u64,
    pub head: u16,
}

const BIAS: i32 = 16383;
const TOP: u64 = 1 << 63;

/// A number that is neither zero nor infinite: mantissa / 2^63 * 2^exponent, with the mantissa's top bit set
#[derive(Clone, Copy, Debug)]
pub struct Parts {
    pub negative: bool,
    pub exponent: i32,
    pub mantissa: u64,
}

/// Shifts right, and sets the lowest bit if anything was lost, so that rounding still knows about it
fn shift_right(value: u128, by: u32) -> u128 {
    match by {
        0 => value,
        1..=127 => value >> by | u128::from(value << (128 - by) != 0),
        _ => u128::from(value != 0),
    }
}

/// Whether to round away from zero. `kept` is odd or even, and `rest` is what's cut off, from its top bit down.
fn rounds_up(mode: Mode, negative: bool, odd: bool, rest: u128) -> bool {
    const HALF: u128 = 1 << 127;
    match mode {
        Mode::Nearest => rest > HALF || rest == HALF && odd,
        Mode::Down => negative && rest != 0,
        Mode::Up => !negative && rest != 0,
        Mode::Zero => false,
        Mode::Odd => !odd && rest != 0,
    }
}

impl F80 {
    pub const ZERO: Self = Self { mantissa: 0, head: 0 };
    pub const ONE: Self = Self { mantissa: TOP, head: 0x3fff };
    pub const INFINITY: Self = Self { mantissa: TOP, head: 0x7fff };
    /// What invalid calculations give
    pub const INDEFINITE: Self = Self { mantissa: 3 << 62, head: 0xffff };

    pub fn new(negative: bool, exponent: u16, mantissa: u64) -> Self {
        Self { mantissa, head: u16::from(negative) << 15 | exponent }
    }

    pub fn negative(self) -> bool {
        self.head >> 15 != 0
    }

    fn biased(self) -> i32 {
        (self.head & 0x7fff).into()
    }

    pub fn is_nan(self) -> bool {
        self.biased() == 0x7fff && self.mantissa << 1 != 0
    }

    pub fn is_infinite(self) -> bool {
        self.biased() == 0x7fff && self.mantissa << 1 == 0
    }

    pub fn is_zero(self) -> bool {
        self.mantissa == 0 && self.biased() != 0x7fff
    }

    pub fn is_denormal(self) -> bool {
        self.biased() == 0 && self.mantissa != 0
    }

    pub fn negate(self) -> Self {
        Self { head: self.head ^ 0x8000, ..self }
    }

    pub fn abs(self) -> Self {
        Self { head: self.head & 0x7fff, ..self }
    }

    pub fn with_sign(self, negative: bool) -> Self {
        Self { head: self.head & 0x7fff | u16::from(negative) << 15, ..self }
    }

    fn quiet(self) -> Self {
        Self { mantissa: self.mantissa | 3 << 62, ..self }
    }

    /// The parts of a number that is neither zero, infinite nor NaN
    pub fn parts(self) -> Parts {
        let shift = self.mantissa.leading_zeros();
        Parts {
            negative: self.negative(),
            exponent: self.biased().max(1) - BIAS - shift as i32,
            mantissa: self.mantissa << shift,
        }
    }

    /// Rounds a value of mantissa / 2^127 * 2^exponent. The mantissa's top bit has to be set, and its lowest one says
    /// whether there was more below it.
    pub fn round(negative: bool, exponent: i32, mantissa: u128, rounding: Rounding) -> Self {
        let (mut exponent, mut value) = (exponent, mantissa);
        let small = exponent < 1 - BIAS;
        if small {
            value = shift_right(value, (1 - BIAS - exponent) as u32);
            exponent = 1 - BIAS;
        }
        let bits = rounding.bits;
        let kept = (value >> (128 - bits)) as u64;
        let mut result = kept << (64 - bits);
        if rounds_up(rounding.mode, negative, kept & 1 != 0, value << bits) {
            let (sum, carry) = result.overflowing_add(1 << (64 - bits));
            result = if carry {
                exponent += 1;
                TOP
            } else {
                sum
            };
        }
        if exponent > BIAS {
            let to_infinity = match rounding.mode {
                Mode::Nearest => true,
                Mode::Down => negative,
                Mode::Up => !negative,
                Mode::Zero | Mode::Odd => false,
            };
            return if to_infinity {
                Self::INFINITY.with_sign(negative)
            } else {
                Self::new(negative, 0x7ffe, u64::MAX << (64 - bits))
            };
        }
        let biased = if small && result & TOP == 0 { 0 } else { exponent + BIAS };
        Self::new(negative, biased as u16, result)
    }

    /// The same for a mantissa that may have zeros at the top, or be zero (which gives a positive zero, or a negative
    /// one when rounding down)
    pub fn round_loose(negative: bool, exponent: i32, mantissa: u128, rounding: Rounding) -> Self {
        if mantissa == 0 {
            return Self::ZERO.with_sign(rounding.mode == Mode::Down)
        }
        let shift = mantissa.leading_zeros();
        Self::round(negative, exponent - shift as i32, mantissa << shift, rounding)
    }

    pub fn from_f64(value: f64) -> Self {
        let bits = value.to_bits();
        let negative = bits >> 63 != 0;
        let exponent = (bits >> 52 & 0x7ff) as i32;
        let fraction = bits << 11 & !TOP;
        match exponent {
            0 if fraction == 0 => Self::ZERO.with_sign(negative),
            0 => {
                let shift = fraction.leading_zeros();
                Self::new(negative, (BIAS - 1022 - shift as i32) as u16, fraction << shift)
            },
            0x7ff if fraction != 0 => Self::new(negative, 0x7fff, fraction | 3 << 62),
            0x7ff => Self::INFINITY.with_sign(negative),
            _ => Self::new(negative, (exponent - 1023 + BIAS) as u16, fraction | TOP),
        }
    }

    pub fn from_i64(value: i64) -> Self {
        if value == 0 {
            return Self::ZERO
        }
        let size = value.unsigned_abs();
        let shift = size.leading_zeros();
        Self::new(value < 0, (BIAS + 63 - shift as i32) as u16, size << shift)
    }

    /// Rounds to a smaller format, with this many bits in its mantissa and this for its lowest and highest exponents.
    /// Gives the exponent's bits and the fraction.
    fn narrow(self, bits: u32, lowest: i32, highest: i32, mode: Mode) -> (u64, u64) {
        let top_exponent = (highest - lowest + 2) as u64;
        if self.is_nan() {
            return (top_exponent, (self.mantissa | 1 << 62) << 1 >> (65 - bits))
        }
        if self.is_infinite() {
            return (top_exponent, 0)
        }
        if self.mantissa == 0 {
            return (0, 0)
        }
        let parts = self.parts();
        let (mut exponent, mut value) = (parts.exponent, u128::from(parts.mantissa) << 64);
        let small = exponent < lowest;
        if small {
            value = shift_right(value, (lowest - exponent) as u32);
            exponent = lowest;
        }
        let mut kept = (value >> (128 - bits)) as u64;
        if rounds_up(mode, parts.negative, kept & 1 != 0, value << bits) {
            kept += 1;
            if kept >> bits != 0 {
                kept >>= 1;
                exponent += 1;
            }
        }
        if exponent > highest {
            let to_infinity = match mode {
                Mode::Nearest => true,
                Mode::Down => parts.negative,
                Mode::Up => !parts.negative,
                Mode::Zero | Mode::Odd => false,
            };
            let most = (1 << (bits - 1)) - 1;
            return if to_infinity { (top_exponent, 0) } else { (top_exponent - 1, most) }
        }
        let leading = kept >> (bits - 1);
        (if leading == 0 { 0 } else { (exponent - lowest + 1) as u64 }, kept & !(leading << (bits - 1)))
    }

    pub fn to_f64(self, mode: Mode) -> f64 {
        let (exponent, fraction) = self.narrow(53, -1022, 1023, mode);
        f64::from_bits(u64::from(self.negative()) << 63 | exponent << 52 | fraction)
    }

    pub fn to_f32(self, mode: Mode) -> f32 {
        let (exponent, fraction) = self.narrow(24, -126, 127, mode);
        f32::from_bits((u64::from(self.negative()) << 31 | exponent << 23 | fraction) as u32)
    }

    /// The 64-bit number that is exactly this one, if there is one
    pub fn as_f64(self) -> Option<f64> {
        let exponent = self.biased() - BIAS;
        if self.mantissa & 0x7ff == 0 && (-1022..=1023).contains(&exponent) && self.mantissa & TOP != 0 {
            let bits = ((exponent + 1023) as u64) << 52 | self.mantissa << 1 >> 12;
            Some(f64::from_bits(u64::from(self.negative()) << 63 | bits))
        } else if self.mantissa == 0 && self.biased() == 0 {
            Some(if self.negative() { -0.0 } else { 0.0 })
        } else {
            None
        }
    }

    /// Rounds to a whole number
    pub fn whole(self, mode: Mode) -> Self {
        if self.is_nan() {
            return self.quiet()
        }
        if self.is_infinite() || self.mantissa == 0 {
            return self
        }
        let parts = self.parts();
        if parts.exponent >= 63 {
            return self
        }
        // The point is this many bits from the right
        let places = (63 - parts.exponent) as u32;
        let value = shift_right(u128::from(parts.mantissa) << 64, places);
        let kept = (value >> 64) as u64;
        let kept = kept + u64::from(rounds_up(mode, parts.negative, kept & 1 != 0, value << 64));
        if kept == 0 {
            Self::ZERO.with_sign(parts.negative)
        } else {
            let shift = kept.leading_zeros();
            Self::new(parts.negative, (BIAS + 63 - shift as i32) as u16, kept << shift)
        }
    }

    /// The whole number this is rounded to, if it isn't too large
    pub fn to_i64(self, mode: Mode) -> Option<i64> {
        let whole = self.whole(mode);
        if whole.is_nan() || whole.is_infinite() {
            return None
        }
        if whole.mantissa == 0 {
            return Some(0)
        }
        let parts = whole.parts();
        if parts.exponent > 63 || parts.exponent == 63 && !(parts.negative && parts.mantissa == TOP) {
            return None
        }
        let size = parts.mantissa >> (63 - parts.exponent);
        Some(if parts.negative { (size as i64).wrapping_neg() } else { size as i64 })
    }

    /// Which NaN comes out of a calculation with one: the one with the larger mantissa
    fn pick_nan(a: Self, b: Self) -> Self {
        match (a.is_nan(), b.is_nan()) {
            (true, false) => a.quiet(),
            (false, true) => b.quiet(),
            _ => {
                let (qa, qb) = (a.quiet(), b.quiet());
                // A signalling NaN gives way to a quiet one
                let (sa, sb) = (a.mantissa >> 62 & 1 == 0, b.mantissa >> 62 & 1 == 0);
                if sa != sb {
                    return if sa { qb } else { qa }
                }
                match qa.mantissa.cmp(&qb.mantissa) {
                    std::cmp::Ordering::Greater => qa,
                    std::cmp::Ordering::Less => qb,
                    std::cmp::Ordering::Equal => {
                        if qa.negative() {
                            qb
                        } else {
                            qa
                        }
                    },
                }
            },
        }
    }

    pub fn add(self, other: Self, rounding: Rounding) -> Self {
        if self.is_nan() || other.is_nan() {
            return Self::pick_nan(self, other)
        }
        match (self.is_infinite(), other.is_infinite()) {
            (true, true) if self.negative() != other.negative() => return Self::INDEFINITE,
            (true, _) => return self,
            (_, true) => return other,
            _ => (),
        }
        if self.mantissa == 0 || other.mantissa == 0 {
            if self.mantissa == 0 && other.mantissa == 0 {
                return if self.negative() == other.negative() {
                    self
                } else {
                    Self::ZERO.with_sign(rounding.mode == Mode::Down)
                }
            }
            let one = if self.mantissa == 0 { other } else { self }.parts();
            return Self::round(one.negative, one.exponent, u128::from(one.mantissa) << 64, rounding)
        }
        let (mut a, mut b) = (self.parts(), other.parts());
        if (b.exponent, b.mantissa) > (a.exponent, a.mantissa) {
            std::mem::swap(&mut a, &mut b);
        }
        // One bit is left free at the top for the carry
        let large = u128::from(a.mantissa) << 63;
        let small = shift_right(u128::from(b.mantissa) << 63, (a.exponent - b.exponent) as u32);
        let sum = if a.negative == b.negative { large + small } else { large - small };
        Self::round_loose(a.negative, a.exponent + 1, sum, rounding)
    }

    pub fn sub(self, other: Self, rounding: Rounding) -> Self {
        if other.is_nan() {
            return Self::pick_nan(self, other)
        }
        self.add(other.negate(), rounding)
    }

    pub fn mul(self, other: Self, rounding: Rounding) -> Self {
        if self.is_nan() || other.is_nan() {
            return Self::pick_nan(self, other)
        }
        let negative = self.negative() != other.negative();
        if self.is_infinite() || other.is_infinite() {
            return if self.is_zero() || other.is_zero() {
                Self::INDEFINITE
            } else {
                Self::INFINITY.with_sign(negative)
            }
        }
        if self.mantissa == 0 || other.mantissa == 0 {
            return Self::ZERO.with_sign(negative)
        }
        let (a, b) = (self.parts(), other.parts());
        let product = u128::from(a.mantissa) * u128::from(b.mantissa);
        Self::round_loose(negative, a.exponent + b.exponent + 1, product, rounding)
    }

    pub fn div(self, other: Self, rounding: Rounding) -> Self {
        if self.is_nan() || other.is_nan() {
            return Self::pick_nan(self, other)
        }
        let negative = self.negative() != other.negative();
        match (self.is_infinite(), other.is_infinite()) {
            (true, true) => return Self::INDEFINITE,
            (true, false) => return Self::INFINITY.with_sign(negative),
            (false, true) => return Self::ZERO.with_sign(negative),
            _ => (),
        }
        match (self.mantissa == 0, other.mantissa == 0) {
            (true, true) => return Self::INDEFINITE,
            (false, true) => return Self::INFINITY.with_sign(negative),
            (true, false) => return Self::ZERO.with_sign(negative),
            _ => (),
        }
        let (a, b) = (self.parts(), other.parts());
        let divisor = u128::from(b.mantissa);
        let dividend = u128::from(a.mantissa) << 64;
        // Up to 65 bits, and then 63 more
        let (first, rest) = (dividend / divisor, dividend % divisor);
        let (second, rest) = ((rest << 63) / divisor, (rest << 63) % divisor);
        let quotient = first << 63 | second | u128::from(rest != 0);
        Self::round_loose(negative, a.exponent - b.exponent, quotient, rounding)
    }

    pub fn sqrt(self, rounding: Rounding) -> Self {
        if self.is_nan() {
            return self.quiet()
        }
        if self.is_zero() {
            return self
        }
        if self.negative() {
            return Self::INDEFINITE
        }
        if self.is_infinite() {
            return self
        }
        let parts = self.parts();
        // The root of a number from 1 to 4, as a whole number of 128 bits
        let odd = parts.exponent & 1 != 0;
        let value = u128::from(parts.mantissa) << if odd { 64 } else { 63 };
        let (root, rest) = square_root(value);
        // More than half of the last place is missing if (root + 1/2)^2 is still smaller
        let below = match rest {
            0 => 0,
            rest if rest > root => (1u128 << 63) + 1,
            _ => 1,
        };
        Self::round_loose(false, parts.exponent >> 1, root << 64 | below, rounding)
    }

    /// Compares two numbers. There's no answer if one is NaN.
    pub fn compare(self, other: Self) -> Option<std::cmp::Ordering> {
        if self.is_nan() || other.is_nan() {
            return None
        }
        // Numbers with the same sign are in the order of their bits
        let key = |n: Self| {
            let size = u128::from(n.head & 0x7fff) << 64 | u128::from(n.mantissa);
            if n.is_zero() {
                0
            } else if n.negative() {
                -(size as i128)
            } else {
                size as i128
            }
        };
        Some(key(self).cmp(&key(other)))
    }

    /// Multiplies with a power of two
    pub fn scale(self, by: Self, rounding: Rounding) -> Self {
        if self.is_nan() || by.is_nan() {
            return Self::pick_nan(self, by)
        }
        if by.is_infinite() {
            return match (by.negative(), self.is_infinite(), self.is_zero()) {
                (false, _, true) | (true, true, _) => Self::INDEFINITE,
                (false, ..) => Self::INFINITY.with_sign(self.negative()),
                (true, ..) => Self::ZERO.with_sign(self.negative()),
            }
        }
        if self.is_infinite() || self.is_zero() {
            return self
        }
        let by = by.to_i64(Mode::Zero).unwrap_or(if by.negative() { -0x1_0000 } else { 0x1_0000 });
        let parts = self.parts();
        let exponent = parts.exponent + by.clamp(-0x1_0000, 0x1_0000) as i32;
        // What's in the register isn't rounded, only what doesn't fit
        Self::round(parts.negative, exponent, u128::from(parts.mantissa) << 64, Rounding { bits: 64, ..rounding })
    }

    /// The rest of a division, with the quotient's last three bits, or None in their place if there's more to do.
    /// `nearest` rounds the quotient to the nearest number, instead of towards zero.
    pub fn remainder(self, other: Self, nearest: bool) -> (Self, Option<u32>) {
        if self.is_nan() || other.is_nan() {
            return (Self::pick_nan(self, other), Some(0))
        }
        if self.is_infinite() || other.is_zero() {
            return (Self::INDEFINITE, Some(0))
        }
        if other.is_infinite() || self.is_zero() {
            return (self, Some(0))
        }
        let (a, b) = (self.parts(), other.parts());
        let distance = a.exponent - b.exponent;
        if distance < -1 {
            return (self, Some(0))
        }
        let divisor = u128::from(b.mantissa);
        if distance >= 64 {
            // Only some of it is done at once
            let part = 32 + (distance & 31) as u32;
            let rest = (u128::from(a.mantissa) << part) % divisor;
            let exponent = a.exponent - part as i32;
            return (Self::round_loose(a.negative, exponent, rest << 64, NEAREST).zero_with(a.negative), None)
        }
        let (mut quotient, mut rest, exponent) = if distance < 0 {
            // The other one is up to twice as large. Halves are counted, so that nothing is lost.
            (0u128, u128::from(a.mantissa), a.exponent)
        } else {
            let dividend = u128::from(a.mantissa) << distance;
            (dividend / divisor, dividend % divisor, b.exponent)
        };
        let mut negative = a.negative;
        if nearest {
            let whole = if distance < 0 { divisor << 1 } else { divisor };
            if rest * 2 > whole || rest * 2 == whole && quotient & 1 != 0 {
                rest = whole - rest;
                quotient += 1;
                negative = !negative;
            }
        }
        let result = Self::round_loose(negative, exponent, rest << 64, NEAREST).zero_with(a.negative);
        (result, Some(quotient as u32 & 7))
    }

    /// The same, but if it's zero, with this sign
    fn zero_with(self, negative: bool) -> Self {
        if self.is_zero() {
            self.with_sign(negative)
        } else {
            self
        }
    }

    /// The exponent as a number, and the mantissa as one from 1 to 2
    pub fn extract(self) -> (Self, Self) {
        if self.is_nan() {
            return (self.quiet(), self.quiet())
        }
        if self.is_infinite() {
            return (Self::INFINITY, self)
        }
        if self.is_zero() {
            return (Self::INFINITY.negate(), self)
        }
        let parts = self.parts();
        (Self::from_i64(parts.exponent.into()), Self::new(parts.negative, BIAS as u16, parts.mantissa))
    }
}

/// The square root of a whole number, and what's left. The number has to have one of its two top bits set.
fn square_root(value: u128) -> (u128, u128) {
    let (mut root, mut rest) = (0u128, 0u128);
    for i in (0..64).rev() {
        rest = rest << 2 | value >> (2 * i) & 3;
        let try_one = root << 2 | 1;
        root <<= 1;
        if rest >= try_one {
            rest -= try_one;
            root |= 1;
        }
    }
    (root, rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOUBLE: Rounding = Rounding { bits: 53, mode: Mode::Nearest };

    #[test]
    fn converts_there_and_back() {
        for value in [0.0, -0.0, 1.0, -2.5, 1e300, 1e-300, 5e-324, 2.3e-308, f64::MAX, f64::INFINITY, 0.1] {
            assert_eq!(F80::from_f64(value).to_f64(Mode::Nearest).to_bits(), value.to_bits(), "{}", value);
            if value.is_normal() {
                assert_eq!(F80::from_f64(value).as_f64(), Some(value));
            }
        }
        assert!(F80::from_f64(f64::NAN).to_f64(Mode::Nearest).is_nan());
        assert_eq!(F80::from_f64(0.1).to_f32(Mode::Nearest), 0.1f32);
        assert_eq!(F80::from_f64(1e-40).to_f32(Mode::Nearest), 1e-40f32);
        assert_eq!(F80::from_f64(1e40).to_f32(Mode::Zero), f32::MAX);
        assert_eq!(F80::from_i64(i64::MIN).to_i64(Mode::Nearest), Some(i64::MIN));
        assert_eq!(F80::from_i64(i64::MAX).to_i64(Mode::Nearest), Some(i64::MAX));
        assert_eq!(F80::from_f64(2.5).to_i64(Mode::Nearest), Some(2));
        assert_eq!(F80::from_f64(3.5).to_i64(Mode::Nearest), Some(4));
        assert_eq!(F80::from_f64(-2.5).to_i64(Mode::Down), Some(-3));
        assert_eq!(F80::from_f64(1e30).to_i64(Mode::Nearest), None);
    }

    #[test]
    fn with_53_bits_like_f64() {
        let mut seed = 12345u64;
        let mut number = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let exponent = 1023 - 40 + (seed >> 32) % 80;
            f64::from_bits(seed & 1 << 63 | exponent << 52 | seed.rotate_left(17) & ((1 << 52) - 1))
        };
        for _ in 0..20000 {
            let (a, b) = (number(), number());
            let (x, y) = (F80::from_f64(a), F80::from_f64(b));
            let back = |v: F80| v.as_f64().unwrap();
            assert_eq!(back(x.add(y, DOUBLE)), a + b);
            assert_eq!(back(x.sub(y, DOUBLE)), a - b);
            assert_eq!(back(x.mul(y, DOUBLE)), a * b);
            assert_eq!(back(x.div(y, DOUBLE)), a / b);
            assert_eq!(back(x.abs().sqrt(DOUBLE)), a.abs().sqrt());
            assert_eq!(x.compare(y), a.partial_cmp(&b));
            assert_eq!(x.whole(Mode::Zero).to_f64(Mode::Nearest), a.trunc());
            let (rest, _) = x.remainder(y, false);
            if (a / b).abs() < 2f64.powi(60) {
                assert_eq!(rest.to_f64(Mode::Nearest), a % b, "{} % {}", a, b);
            }
        }
    }
}
