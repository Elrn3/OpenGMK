//! GameMaker: Studio's maths functions, where they differ from GameMaker 8's (IWannaOpen).
//!
//! Every formula here was fitted to what the real runner (GameMaker: Studio 1.4.1804) gave in a test game
//! (gmsref/reference.txt). The runner works angles, directions and distances out in 32-bit floats, as it keeps an
//! instance's motion (see instance.rs): the trigonometric functions take a 32-bit number and give a 32-bit result,
//! and its pi is the 32-bit one. Square roots, powers and logarithms are 64-bit. The 32-bit sines and cosines are
//! worked out in 64 bits and rounded, so that every platform gets the same.

use super::{
    kernel::{opengmk, Function},
    vm::Var,
};
use crate::{
    game::Game,
    gml::{self, Context},
    instance::{cos32, gms_lengthdir, gms_radians, sin32},
    math::Real,
};

/// The runner's pi
const PI: f64 = std::f32::consts::PI as f64;

fn real(args: &[Var], i: usize) -> gml::Result<f64> {
    args.get(i).map_or(Ok(0.0), Var::real)
}

fn f32of(x: f64) -> f64 {
    x as f32 as f64
}

/// A function of one number, given and worked out as a 32-bit one
fn single(args: &[Var], f: fn(f64) -> f64) -> gml::Result<f64> {
    Ok(f32of(f(f32of(real(args, 0)?))))
}

/// OpenGMK's function, which stops the game as GM8 does, for a number the function can't take
fn or_error(game: &mut Game, context: &mut Context, name: &str, args: &[Var], v: f64) -> gml::Result<Var> {
    if v.is_finite() {
        Ok(Var::Real(v))
    } else {
        opengmk(game, context, name, args)
    }
}

/// A 32-bit result within 0.0001 of 0 is +0: dsin(180) and dcos(90) are 0
fn near_zero(v: f64) -> f64 {
    if v.abs() < 0.0001 { 0.0 } else { v }
}

fn radtodeg32(r: f64) -> f64 {
    f32of(r * 180.0 / PI)
}

macro_rules! trig {
    ($name:ident, $f:expr) => {
        fn $name(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
            let v = single(&args, $f)?;
            or_error(game, context, stringify!($name), &args, v)
        }
    };
}

trig!(sin, f64::sin);
trig!(cos, f64::cos);
trig!(tan, f64::tan);
trig!(arcsin, f64::asin);
trig!(arccos, f64::acos);
trig!(arctan, f64::atan);

fn arctan2(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let (y, x) = (f32of(real(&args, 0)?), f32of(real(&args, 1)?));
    Ok(Var::Real(f32of(y.atan2(x))))
}

/// dsin, dcos and dtan: the angle in radians as a 32-bit number, as instances' directions are
macro_rules! degrees_trig {
    ($name:ident, $f:expr) => {
        fn $name(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
            let r = gms_radians(Real::from(real(&args, 0)?)) as f64;
            Ok(Var::Real(near_zero(f32of($f(r)))))
        }
    };
}

degrees_trig!(dsin, f64::sin);
degrees_trig!(dcos, f64::cos);
degrees_trig!(dtan, f64::tan);

/// darcsin, darccos and darctan: arcsin, arccos and arctan, in degrees
macro_rules! degrees_arc {
    ($name:ident, $plain:literal, $f:expr) => {
        fn $name(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
            let v = single(&args, $f)?;
            if v.is_finite() { Ok(Var::Real(radtodeg32(v))) } else { opengmk(game, context, $plain, &args) }
        }
    };
}

degrees_arc!(darcsin, "arcsin", f64::asin);
degrees_arc!(darccos, "arccos", f64::acos);
degrees_arc!(darctan, "arctan", f64::atan);

fn darctan2(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let r = arctan2(game, context, args)?.real()?;
    Ok(Var::Real(radtodeg32(r)))
}

fn degtorad(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    Ok(Var::Real(real(&args, 0)? * PI / 180.0))
}

fn radtodeg(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    Ok(Var::Real(real(&args, 0)? * 180.0 / PI))
}

fn lengthdir_x(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    Ok(Var::Real(gms_lengthdir(Real::from(real(&args, 0)?), Real::from(real(&args, 1)?), true).into_inner()))
}

fn lengthdir_y(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    Ok(Var::Real(gms_lengthdir(Real::from(real(&args, 0)?), Real::from(real(&args, 1)?), false).into_inner()))
}

/// The direction from one point to another, 0 to 360 as a 32-bit number (from a point to itself, 0)
pub fn direction(x1: f64, y1: f64, x2: f64, y2: f64) -> f64 {
    let (dx, dy) = (x2 - x1, -(y2 - y1));
    if dx == 0.0 && dy == 0.0 {
        return 0.0
    }
    let mut d = f32of(dy.atan2(dx)) * 180.0 / PI;
    if d < 0.0 {
        d += 360.0;
    }
    f32of(d)
}

fn point_direction(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    Ok(Var::Real(direction(real(&args, 0)?, real(&args, 1)?, real(&args, 2)?, real(&args, 3)?)))
}

/// The square root of a sum of squares, as a 32-bit number
fn length32(squares: f64) -> f64 {
    (squares as f32).sqrt() as f64
}

fn point_distance(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let (dx, dy) = (real(&args, 2)? - real(&args, 0)?, real(&args, 3)? - real(&args, 1)?);
    Ok(Var::Real(length32(dx * dx + dy * dy)))
}

fn point_distance_3d(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let dx = real(&args, 3)? - real(&args, 0)?;
    let dy = real(&args, 4)? - real(&args, 1)?;
    let dz = real(&args, 5)? - real(&args, 2)?;
    Ok(Var::Real(length32(dx * dx + dy * dy + dz * dz)))
}

/// GameMaker: Studio's dot_product doesn't make the vectors unit length first, as GM8's does
fn dot_product(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    Ok(Var::Real(real(&args, 0)? * real(&args, 2)? + real(&args, 1)? * real(&args, 3)?))
}

fn dot_product_3d(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let a: Vec<f64> = (0..6).map(|i| real(&args, i)).collect::<gml::Result<_>>()?;
    Ok(Var::Real(a[0] * a[3] + a[1] * a[4] + a[2] * a[5]))
}

/// Unit vectors' dot product: the numbers are made 32-bit, as are the vectors' lengths
fn normalised(a: &[f64], b: &[f64]) -> f64 {
    let a: Vec<f64> = a.iter().map(|&v| f32of(v)).collect();
    let b: Vec<f64> = b.iter().map(|&v| f32of(v)).collect();
    let la = length32(a.iter().map(|v| v * v).sum());
    let lb = length32(b.iter().map(|v| v * v).sum());
    a.iter().zip(&b).map(|(x, y)| (x / la) * (y / lb)).sum()
}

fn dot_product_normalised(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let a: Vec<f64> = (0..4).map(|i| real(&args, i)).collect::<gml::Result<_>>()?;
    Ok(Var::Real(normalised(&a[0..2], &a[2..4])))
}

fn dot_product_3d_normalised(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let a: Vec<f64> = (0..6).map(|i| real(&args, i)).collect::<gml::Result<_>>()?;
    Ok(Var::Real(normalised(&a[0..3], &a[3..6])))
}

/// To the nearest whole number, halves to the even one, through a 64-bit integer (so round(-0.5) is +0)
fn round(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let x = real(&args, 0)?;
    if x.abs() < 9223372036854775808.0 {
        let r = x.round();
        let even = if (x - x.trunc()).abs() == 0.5 { 2.0 * (x / 2.0).round() } else { r };
        Ok(Var::Real(even as i64 as f64))
    } else {
        Ok(Var::Real(x))
    }
}

/// The middle number, or with an even count the higher of the two in the middle
fn median(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let mut values: Vec<f64> = args.iter().map(Var::real).collect::<gml::Result<_>>()?;
    if values.is_empty() {
        return Ok(Var::Real(0.0))
    }
    values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    Ok(Var::Real(values[values.len() / 2]))
}

fn log2(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let v = real(&args, 0)?.ln() / 2f64.ln();
    or_error(game, context, "log2", &args, v)
}

fn logn(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let v = real(&args, 1)?.ln() / real(&args, 0)?.ln();
    or_error(game, context, "logn", &args, v)
}

/// The number with `dec` decimals (see value.rs), padded with spaces to tot + dec characters
fn string_format(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    match args.first() {
        Some(Var::Real(x)) => {
            let tot = real(&args, 1)?.max(0.0).min(1000.0) as usize;
            let dec = real(&args, 2)?.max(0.0).min(100.0) as usize;
            let digits = gml::value::gms_fixed(*x, dec);
            Ok(Var::from(format!("{:>width$}", digits, width = tot + dec).as_str()))
        },
        _ => opengmk(game, context, "string_format", &args),
    }
}

/// motion_add adds the 32-bit cosine and sine of the 32-bit angle in radians, times the 32-bit speed, to the speeds,
/// rounding only the sums (as gravity does; see movement.rs)
fn motion_add(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let (dir, speed) = (real(&args, 0)?, f32of(real(&args, 1)?));
    let r = gms_radians(Real::from(dir));
    let instance = game.room.instance_list.get(context.this);
    let hspeed = instance.hspeed.get().into_inner() + cos32(r) as f64 * speed;
    let vspeed = instance.vspeed.get().into_inner() - sin32(r) as f64 * speed;
    instance.set_hvspeed(Real::from(hspeed), Real::from(vspeed));
    Ok(Var::Real(0.0))
}

/// The maths function with this name, if GameMaker: Studio's works differently from OpenGMK's
pub fn find(name: &str) -> Option<Function> {
    Some(Function(match name {
        "sin" => sin,
        "cos" => cos,
        "tan" => tan,
        "arcsin" => arcsin,
        "arccos" => arccos,
        "arctan" => arctan,
        "arctan2" => arctan2,
        "dsin" => dsin,
        "dcos" => dcos,
        "dtan" => dtan,
        "darcsin" => darcsin,
        "darccos" => darccos,
        "darctan" => darctan,
        "darctan2" => darctan2,
        "degtorad" => degtorad,
        "radtodeg" => radtodeg,
        "lengthdir_x" => lengthdir_x,
        "lengthdir_y" => lengthdir_y,
        "point_direction" => point_direction,
        "point_distance" => point_distance,
        "point_distance_3d" => point_distance_3d,
        "dot_product" => dot_product,
        "dot_product_3d" => dot_product_3d,
        "dot_product_normalised" => dot_product_normalised,
        "dot_product_3d_normalised" => dot_product_3d_normalised,
        "round" => round,
        "median" => median,
        "log2" => log2,
        "logn" => logn,
        "string_format" => string_format,
        "motion_add" => motion_add,
        _ => return None,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(v: f64) -> String {
        format!("{:016x}", v.to_bits())
    }

    /// Values the real runner gave (gmsref/reference.txt)
    #[test]
    fn matches_the_real_runner() {
        assert_eq!(hex(direction(0.1, 0.2, 3.3, 7.7)), "407251b380000000");
        assert_eq!(hex(direction(0.0, 0.0, 1.0, 0.0)), "8000000000000000");
        assert_eq!(hex(direction(0.0, 0.0, 0.0, 0.0)), "0000000000000000");
        assert_eq!(hex(direction(0.0, 0.0, -1.0, 0.0)), "4066800000000000");
        assert_eq!(hex(length32(3.2 * 3.2 + 7.5 * 7.5)), "40204eeb60000000");
        assert_eq!(hex(normalised(&[1.1, 2.2], &[3.3, 4.4])), "3fef7bdcc4be2746");
        assert_eq!(hex(f32of(f32of(100.1).sin())), "bfdabc66a0000000");
        assert_eq!(hex(radtodeg32(f32of(f32of(0.31).asin()))), "40320f29a0000000");
        assert_eq!(gml::value::gms_fixed(2.675, 2), "2.67");
        assert_eq!(gml::value::gms_fixed(255.255, 2), "255.26");
        assert_eq!(gml::value::gms_fixed(-0.004, 2), "-0.00");
        assert_eq!(gml::value::gms_fixed(99.95, 1), "100.0");
        assert_eq!(gml::value::gms_fixed(0.000123, 10), "0.0001230000");
        assert_eq!(gml::value::gms_real_string(18446744073709551616.0), "18446744073709552000.00");
        assert_eq!(gml::value::gms_real_string(-9223372036854775808.0), "-9223372036854775808");
        assert_eq!(gml::value::gms_real_string(-0.0), "0");
        assert_eq!(gml::value::gms_real_string(1e20), "100000000000000000000.00");
    }
}
