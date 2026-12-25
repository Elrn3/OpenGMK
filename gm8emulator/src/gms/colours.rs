//! GameMaker: Studio's functions for colours and transparency, where they differ from GameMaker 8's (IWannaOpen).
//!
//! Fitted to what the real runner (GameMaker: Studio 1.4.1804) gave in a test game (gmsref/reference.txt, group
//! colour9 and alpha9): 828 colours from make_colour_hsv, 312 from merge_colour, and the parts of 24 colours.

use super::{kernel::Function, vm::Var};
use crate::{
    game::Game,
    gml::{self, Context},
    math::Real,
};

/// An argument cut to a whole number
fn int(args: &[Var], i: usize) -> gml::Result<i32> {
    args.get(i).map_or(Ok(0), Var::int).map(|v| v as i32)
}

fn answer(value: impl Into<f64>) -> gml::Result<Var> {
    Ok(Var::Real(value.into()))
}

/// To a whole number, halves to even
fn round(v: f64) -> i32 {
    (if (v - v.trunc()).abs() == 0.5 { 2.0 * (v / 2.0).round() } else { v.round() }) as i32
}

fn pack(red: i32, green: i32, blue: i32) -> i32 {
    red & 255 | (green & 255) << 8 | (blue & 255) << 16
}

fn unpack(colour: i32) -> [f64; 3] {
    [0, 8, 16].map(|shift| f64::from(colour >> shift & 255))
}

/// Just added up: parts over 255 or under 0 change the next one too
pub fn from_rgb(red: i32, green: i32, blue: i32) -> i32 {
    red.wrapping_add(green.wrapping_mul(256)).wrapping_add(blue.wrapping_mul(65536))
}

fn make_colour_rgb(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    answer(from_rgb(int(&args, 0)?, int(&args, 1)?, int(&args, 2)?))
}

/// The colour with this hue, saturation and value, each from 0 to 255
pub fn from_hsv(hue: i32, saturation: i32, value: i32) -> i32 {
    let (h, s, v) = (f64::from(hue & 255), f64::from(saturation & 255) / 255.0, f64::from(value & 255) / 255.0);
    let chroma = v * s;
    let sixth = h * 360.0 / 255.0 / 60.0;
    let x = chroma * (1.0 - (sixth % 2.0 - 1.0).abs());
    let (r, g, b) = match sixth as i32 {
        0 | 6 => (chroma, x, 0.0),
        1 => (x, chroma, 0.0),
        2 => (0.0, chroma, x),
        3 => (0.0, x, chroma),
        4 => (x, 0.0, chroma),
        _ => (chroma, 0.0, x),
    };
    let part = |c: f64| round((c + v - chroma) * 255.0);
    pack(part(r), part(g), part(b))
}

fn make_colour_hsv(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    answer(from_hsv(int(&args, 0)?, int(&args, 1)?, int(&args, 2)?))
}

/// Hue, saturation and value, rounded with halves up
fn to_hsv(colour: i32) -> [f64; 3] {
    let [r, g, b] = unpack(colour);
    let (most, least) = (r.max(g).max(b), r.min(g).min(b));
    let chroma = most - least;
    if chroma == 0.0 {
        return [0.0, 0.0, most]
    }
    let sixth = if most == r {
        (g - b) / chroma
    } else if most == g {
        2.0 + (b - r) / chroma
    } else {
        4.0 + (r - g) / chroma
    };
    let degrees = if sixth < 0.0 { sixth * 60.0 + 360.0 } else { sixth * 60.0 };
    [(degrees / 360.0 * 255.0 + 0.5).floor(), (chroma / most * 255.0 + 0.5).floor(), most]
}

fn colour_get_hue(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    answer(to_hsv(int(&args, 0)?)[0])
}

fn colour_get_saturation(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    answer(to_hsv(int(&args, 0)?)[1])
}

fn colour_get_value(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    answer(to_hsv(int(&args, 0)?)[2])
}

/// The parts of a colour come from signed divisions, so those of -1 are -1, 0 and 0
fn colour_get_red(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    answer(int(&args, 0)? % 256)
}

fn colour_get_green(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    answer(int(&args, 0)? / 256 % 256)
}

fn colour_get_blue(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    answer(int(&args, 0)? / 65536 % 256)
}

/// A colour between two, with how much of each there is as 32-bit floats
pub fn merge(colour1: i32, colour2: i32, amount: f64) -> i32 {
    let amount = amount as f32;
    let (part1, part2) = (f64::from(1.0 - amount), f64::from(amount));
    let (a, b) = (unpack(colour1), unpack(colour2));
    let part = |i: usize| round(a[i] * part1 + b[i] * part2);
    pack(part(0), part(1), part(2))
}

fn merge_colour(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    answer(merge(int(&args, 0)?, int(&args, 1)?, args.get(2).map_or(Ok(0.0), Var::real)?))
}

/// Kept as a byte in the drawing colour: 0.5 is 127 of 255
fn draw_set_alpha(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let alpha = args.first().map_or(Ok(0.0), Var::real)?.max(0.0).min(1.0);
    game.draw_alpha = Real::from(f64::from(((alpha * 255.0).floor() / 255.0) as f32));
    answer(0)
}

/// The colour function with this name, if GameMaker: Studio's works differently from OpenGMK's. Studio spells "color"
/// as "colour" too.
pub fn find(name: &str) -> Option<Function> {
    Some(Function(match name.replace("colour", "color").as_str() {
        "make_color_rgb" => make_colour_rgb,
        "make_color_hsv" => make_colour_hsv,
        "color_get_red" => colour_get_red,
        "color_get_green" => colour_get_green,
        "color_get_blue" => colour_get_blue,
        "color_get_hue" => colour_get_hue,
        "color_get_saturation" => colour_get_saturation,
        "color_get_value" => colour_get_value,
        "merge_color" => merge_colour,
        "draw_set_alpha" => draw_set_alpha,
        _ => return None,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Some of the real runner's answers
    #[test]
    fn matches_the_real_runner() {
        assert_eq!(from_rgb(300, -5, 12), 785452);
        assert_eq!(from_rgb(255, 1, 2), 131583);
        assert_eq!(from_hsv(43, 64, 99), 4875107);
        assert_eq!(from_hsv(0, 64, 280), 1184280);
        assert_eq!(from_hsv(-10, 128, 200), 7955656);
        assert_eq!([0.1, 0.5, 0.7, 0.9, 1.5].map(|a| merge(12345, 999, a)), [11082, 6800, 4531, 2262, 60478]);
        assert_eq!(to_hsv(3982789), [43.0, 177.0, 197.0]);
        assert_eq!(to_hsv(1049728), [251.0, 247.0, 128.0]);
    }
}
