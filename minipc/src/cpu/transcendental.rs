//! The x87's sines, logarithms and so on. They're worked out with about 120 bits and then rounded to 64, so they're
//! the same on every phone.

use super::float80::{Mode, F80, NEAREST};

/// mantissa / 2^127 * 2^exponent, where the mantissa's top bit is set unless it's zero
#[derive(Clone, Copy, Debug)]
struct Big {
    negative: bool,
    exponent: i32,
    mantissa: u128,
}

const ZERO: Big = Big { negative: false, exponent: 0, mantissa: 0 };
const ONE: Big = Big { negative: false, exponent: 0, mantissa: 1 << 127 };
/// The natural logarithm of 2
const LN_2: Big = Big { negative: false, exponent: -1, mantissa: 0xb17217f7d1cf79abc9e3b39803f2f6af };
/// 1 / ln 2
const LOG2_E: Big = Big { negative: false, exponent: 0, mantissa: 0xb8aa3b295c17f0bbbe87fed0691d3e89 };
const PI: Big = Big { negative: false, exponent: 1, mantissa: 0xc90fdaa22168c234c4c6628b80dc1cd1 };
/// Half of pi as the x87 knows it, which is 66 bits, as a whole number
const HALF_PI_66: u128 = 0x3_243f_6a88_85a3_08d3;

impl Big {
    fn normal(negative: bool, exponent: i32, mantissa: u128) -> Self {
        if mantissa == 0 {
            return ZERO
        }
        let shift = mantissa.leading_zeros();
        Self { negative, exponent: exponent - shift as i32, mantissa: mantissa << shift }
    }

    /// From a number that is neither infinite nor NaN
    fn from(value: F80) -> Self {
        if value.is_zero() {
            return ZERO
        }
        let parts = value.parts();
        Self { negative: parts.negative, exponent: parts.exponent, mantissa: u128::from(parts.mantissa) << 64 }
    }

    fn from_f64(value: f64) -> Self {
        Self::from(F80::from_f64(value))
    }

    /// The nearest number of 64 bits. (The one of 80 bits would do as well, but this is what the first guesses need.)
    fn to_f64(self) -> f64 {
        self.round().to_f64(Mode::Nearest)
    }

    fn round(self) -> F80 {
        F80::round_loose(self.negative, self.exponent, self.mantissa, NEAREST)
    }

    fn negate(self) -> Self {
        Self { negative: !self.negative, ..self }
    }

    fn halve(self, times: i32) -> Self {
        Self { exponent: self.exponent - times, ..self }
    }

    fn add(self, other: Self) -> Self {
        if self.mantissa == 0 {
            return other
        }
        if other.mantissa == 0 {
            return self
        }
        let (a, b) = if (other.exponent, other.mantissa) > (self.exponent, self.mantissa) {
            (other, self)
        } else {
            (self, other)
        };
        let shift = (a.exponent - b.exponent + 1) as u32;
        let small = if shift < 128 { b.mantissa >> shift } else { 0 };
        let large = a.mantissa >> 1;
        let sum = if a.negative == b.negative { large + small } else { large - small };
        Self::normal(a.negative, a.exponent + 1, sum)
    }

    fn sub(self, other: Self) -> Self {
        self.add(other.negate())
    }

    fn mul(self, other: Self) -> Self {
        let (ah, al) = (self.mantissa >> 64, self.mantissa & u128::from(u64::MAX));
        let (bh, bl) = (other.mantissa >> 64, other.mantissa & u128::from(u64::MAX));
        let middle = (al * bl >> 64) + (ah * bl & u128::from(u64::MAX)) + (al * bh & u128::from(u64::MAX));
        let high = ah * bh + (ah * bl >> 64) + (al * bh >> 64) + (middle >> 64);
        Self::normal(self.negative != other.negative, self.exponent + other.exponent + 1, high)
    }

    fn div_small(self, by: u32) -> Self {
        let by = u128::from(by);
        // The quotient's lost bits are found by dividing what's left as well
        let (quotient, rest) = (self.mantissa / by, self.mantissa % by);
        let shift = quotient.leading_zeros();
        if self.mantissa == 0 {
            return ZERO
        }
        let more = (rest << 64) / by;
        let low = if shift <= 64 { more >> (64 - shift) } else { more << (shift - 64) };
        Self { negative: self.negative, exponent: self.exponent - shift as i32, mantissa: quotient << shift | low }
    }

    fn div(self, other: Self) -> Self {
        // Newton's way to 1 / other, from 53 bits to 106 and then all of them
        let unit = Self { negative: false, exponent: 0, mantissa: other.mantissa };
        let mut inverse = Self::from_f64(1.0 / unit.to_f64());
        for _ in 0..2 {
            let error = ONE.sub(unit.mul(inverse));
            inverse = inverse.add(inverse.mul(error));
        }
        let mut result = self.mul(inverse);
        if result.mantissa != 0 {
            result.exponent -= other.exponent;
            result.negative = self.negative != other.negative;
        }
        result
    }

    fn is_tiny_to(self, other: Self) -> bool {
        self.mantissa == 0 || self.exponent < other.exponent - 128
    }
}

/// The sine and cosine of an angle that isn't more than a quarter turn
fn sine_and_cosine(angle: Big) -> (Big, Big) {
    let square = angle.mul(angle).negate();
    let series = |first: Big, mut n: u32| {
        let (mut sum, mut term) = (first, first);
        loop {
            term = term.mul(square).div_small(n * (n + 1));
            if term.is_tiny_to(sum) {
                break sum
            }
            sum = sum.add(term);
            n += 2;
        }
    };
    if angle.mantissa == 0 {
        return (ZERO, ONE)
    }
    (series(angle, 2), series(ONE, 1))
}

/// e^x - 1, for numbers around zero
fn exponential_minus_1(x: Big) -> Big {
    let (mut sum, mut term) = (x, x);
    let mut n = 2;
    loop {
        term = term.mul(x).div_small(n);
        if term.is_tiny_to(sum) {
            break sum
        }
        sum = sum.add(term);
        n += 1;
    }
}

/// The natural logarithm of 1 + x, for numbers around zero: 2 * atanh(x / (2 + x))
fn logarithm_near_1(x: Big) -> Big {
    if x.mantissa == 0 {
        return ZERO
    }
    let z = x.div(ONE.add(ONE).add(x));
    let square = z.mul(z);
    let (mut sum, mut power) = (z, z);
    let mut n = 3;
    loop {
        power = power.mul(square);
        let term = power.div_small(n);
        if term.is_tiny_to(sum) {
            break sum.halve(-1)
        }
        sum = sum.add(term);
        n += 2;
    }
}

/// The logarithm to base 2 of a positive number
fn logarithm_2(x: Big) -> Big {
    // Numbers near 1 have to be worked out from what they're away from it, or most of the digits get lost
    let away = x.sub(ONE);
    if away.mantissa == 0 || away.exponent < -5 {
        return logarithm_near_1(away).mul(LOG2_E)
    }
    // A mantissa from 0.75 to 1.5, so that the logarithm isn't near zero when the exponent isn't zero
    let mut mantissa = Big { exponent: 0, ..x };
    let mut exponent = x.exponent;
    if mantissa.mantissa > 3 << 126 {
        mantissa.exponent = -1;
        exponent += 1;
    }
    // A guess, and then the logarithm of what's missing to it
    let guess = Big::from_f64(rough_logarithm(mantissa.to_f64()));
    let missing = mantissa.mul(exponential_minus_1(guess.negate()).add(ONE)).sub(ONE);
    let natural = guess.add(logarithm_near_1(missing));
    natural.mul(LOG2_E).add(Big::from(F80::from_i64(exponent.into())))
}

/// The natural logarithm of a number from 0.75 to 1.5, right to about 40 bits. (Not `f64::ln`, which isn't the same
/// everywhere.)
fn rough_logarithm(x: f64) -> f64 {
    let z = (x - 1.0) / (x + 1.0);
    let square = z * z;
    let mut sum = 0.0;
    for n in (0..12).rev() {
        sum = sum * square + 1.0 / f64::from(2 * n + 1);
    }
    2.0 * z * sum
}

/// The arc tangent of a number from 0 to 1
fn arc_tangent(t: Big) -> Big {
    if t.exponent < -40 {
        // t - t^3/3, and the next one is too small to matter
        return t.sub(t.mul(t).mul(t).div_small(3))
    }
    let rough = rough_arc_tangent(t.to_f64());
    let guess = Big::from_f64(rough);
    // The tangent of what's missing to it
    let (sine, cosine) = sine_and_cosine(guess);
    let missing = t.mul(cosine).sub(sine).div(cosine.add(t.mul(sine)));
    guess.add(missing).sub(missing.mul(missing).mul(missing).div_small(3))
}

fn rough_arc_tangent(t: f64) -> f64 {
    // Half of the angle twice, and then the series
    let halve = |t: f64| t / (1.0 + (1.0 + t * t).sqrt());
    let t = halve(halve(t));
    let square = -t * t;
    let mut sum = 0.0;
    for n in (0..14).rev() {
        sum = sum * square + 1.0 / f64::from(2 * n + 1);
    }
    4.0 * t * sum
}

/// Takes whole quarter turns off an angle, and gives how many there were (the last two bits). None if it's too large.
fn quarter_turns(angle: F80) -> Option<(Big, u32)> {
    let parts = angle.parts();
    if parts.exponent >= 63 {
        return None
    }
    // Half of pi is this number * 2^-65
    let half_pi = HALF_PI_66;
    let eighth = parts.exponent < -1 || parts.exponent == -1 && u128::from(parts.mantissa) << 2 <= half_pi;
    if eighth {
        return Some((Big::from(angle), 0))
    }
    // The angle is mantissa * 2^(exponent - 63). Take the quotient a few bits at a time, to stay within 128 bits.
    let mut rest = u128::from(parts.mantissa) << 2;
    let mut left = parts.exponent;
    let mut quotient = 0u64;
    loop {
        // Here the rest means rest * 2^-65 * 2^left
        quotient = quotient << 1 | u64::from(rest >= half_pi);
        if rest >= half_pi {
            rest -= half_pi;
        }
        if left <= 0 {
            break
        }
        rest <<= 1;
        left -= 1;
    }
    // Exponents below zero only come with angles over an eighth of a turn, whose lowest bits need more room
    let (mut rest, mut unit, mut half_pi) = (rest, 65, half_pi);
    if parts.exponent < 0 {
        rest = u128::from(parts.mantissa) << 2;
        unit = 65 - parts.exponent;
        half_pi <<= -parts.exponent;
        quotient = 0;
    }
    let mut negative = parts.negative;
    if rest * 2 > half_pi {
        rest = half_pi - rest;
        negative = !negative;
        quotient += 1;
    }
    let angle = Big::normal(negative, 127 - unit, rest);
    let turns = quotient as u32 & 3;
    Some((angle, if parts.negative { turns.wrapping_neg() & 3 } else { turns }))
}

/// The sine and cosine. None if the angle is too large, which leaves it as it is.
pub fn sincos(angle: F80) -> Option<(F80, F80)> {
    if angle.is_nan() {
        let nan = angle.add(F80::ZERO, NEAREST);
        return Some((nan, nan))
    }
    if angle.is_infinite() {
        return Some((F80::INDEFINITE, F80::INDEFINITE))
    }
    if angle.is_zero() {
        return Some((angle, F80::ONE))
    }
    let (rest, turns) = quarter_turns(angle)?;
    let (sine, cosine) = sine_and_cosine(rest);
    let (sine, cosine) = match turns {
        0 => (sine, cosine),
        1 => (cosine, sine.negate()),
        2 => (sine.negate(), cosine.negate()),
        _ => (cosine.negate(), sine),
    };
    Some((sine.round(), cosine.round()))
}

/// The tangent
pub fn tan(angle: F80) -> Option<F80> {
    if angle.is_nan() || angle.is_infinite() || angle.is_zero() {
        return sincos(angle).map(|(sine, _)| sine)
    }
    let (rest, turns) = quarter_turns(angle)?;
    let (sine, cosine) = sine_and_cosine(rest);
    Some(if turns & 1 == 0 { sine.div(cosine) } else { cosine.div(sine).negate() }.round())
}

/// The angle of the point (x, y)
pub fn atan2(y: F80, x: F80) -> F80 {
    if y.is_nan() || x.is_nan() {
        return y.add(x, NEAREST)
    }
    let signed = |angle: Big| Big { negative: y.negative(), ..angle }.round();
    let quarter = PI.halve(1);
    if y.is_infinite() {
        return signed(match (x.is_infinite(), x.negative()) {
            (false, _) => quarter,
            (true, false) => PI.halve(2),
            (true, true) => quarter.add(PI.halve(2)),
        })
    }
    if y.is_zero() || x.is_infinite() {
        return if x.negative() {
            signed(PI)
        } else if y.negative() {
            F80::ZERO.negate()
        } else {
            F80::ZERO
        }
    }
    if x.is_zero() {
        return signed(quarter)
    }
    let (a, b) = (Big::from(y.abs()), Big::from(x.abs()));
    let steep = (a.exponent, a.mantissa) > (b.exponent, b.mantissa);
    let mut angle = if steep { quarter.sub(arc_tangent(b.div(a))) } else { arc_tangent(a.div(b)) };
    if x.negative() {
        angle = PI.sub(angle);
    }
    signed(angle)
}

/// y * log2(x)
pub fn y_log2(x: F80, y: F80) -> F80 {
    if x.is_nan() || y.is_nan() {
        return x.add(y, NEAREST)
    }
    if x.negative() && !x.is_zero() {
        return F80::INDEFINITE
    }
    if x.is_zero() || x.is_infinite() {
        // The logarithm is infinite
        let logarithm = if x.is_zero() { F80::INFINITY.negate() } else { F80::INFINITY };
        return logarithm.mul(y, NEAREST)
    }
    let logarithm = logarithm_2(Big::from(x));
    if y.is_infinite() || y.is_zero() || logarithm.mantissa == 0 {
        return logarithm.round().mul(y, NEAREST)
    }
    logarithm.mul(Big::from(y)).round()
}

/// y * log2(x + 1), for small numbers
pub fn y_log2_plus_1(x: F80, y: F80) -> F80 {
    if x.is_nan() || y.is_nan() || x.is_infinite() || y.is_infinite() || x.is_zero() || y.is_zero() {
        return x.mul(y, NEAREST)
    }
    let x = Big::from(x);
    let logarithm = if x.exponent < -5 {
        logarithm_near_1(x).mul(LOG2_E)
    } else {
        let sum = x.add(ONE);
        if sum.negative || sum.mantissa == 0 {
            return F80::INDEFINITE
        }
        logarithm_2(sum)
    };
    logarithm.mul(Big::from(y)).round()
}

/// 2^x - 1, for numbers from -1 to 1
pub fn exp2_minus_1(x: F80) -> F80 {
    if x.is_nan() {
        return x.add(F80::ZERO, NEAREST)
    }
    if x.is_zero() {
        return x
    }
    if x.is_infinite() || x.parts().exponent > 0 {
        // Undefined. Processors leave most of these as they are.
        return x
    }
    exponential_minus_1(Big::from(x).mul(LN_2)).round()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(value: F80, wanted: f64) {
        let value = value.to_f64(Mode::Nearest);
        assert!((value - wanted).abs() <= wanted.abs() * 3e-16, "{:?} should be {:?}", value, wanted);
    }

    #[test]
    fn like_the_mathematical_ones() {
        for x in [1e-20, 0.001, 0.3, 0.7853, 0.7854, 1.0, 1.5, 1.6, 2.3, 3.1, 3.2, 4.7, 4.8, 6.2, 6.3, 100.0, 12345.678]
        {
            for x in [x, -x] {
                let f = F80::from_f64(x);
                let (sine, cosine) = sincos(f).unwrap();
                close(sine, x.sin());
                close(cosine, x.cos());
                close(tan(f).unwrap(), x.tan());
                for y in [1.0, -1.0, 3.3, 1e-9] {
                    close(atan2(f, F80::from_f64(y)), x.atan2(y));
                }
            }
            close(y_log2(F80::from_f64(x), F80::ONE), x.log2());
            close(y_log2_plus_1(F80::from_f64(x.min(0.29)), F80::ONE), x.min(0.29).ln_1p() / std::f64::consts::LN_2);
        }
        for x in [1e-20, 0.001, 0.3, 0.99, -0.99, -0.5] {
            close(exp2_minus_1(F80::from_f64(x)), (x * std::f64::consts::LN_2).exp_m1());
        }
        assert_eq!(y_log2(F80::from_f64(1024.0), F80::ONE).to_f64(Mode::Nearest), 10.0);
        assert!(sincos(F80::from_f64(1e19)).is_none());
    }
}
