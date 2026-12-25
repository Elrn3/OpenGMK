//! GameMaker: Studio's string functions, where they differ from GameMaker 8's (IWannaOpen).
//!
//! GameMaker: Studio's strings are UTF-8, and its string functions count characters, not bytes. But the real runner
//! reads UTF-8 its own way (see `char_len`), so these read it that way too, rather than as Rust does. Each was checked
//! against the real runner (GameMaker: Studio 1.4.1804) in a test game (gmsref/reference.txt).

use super::{kernel::Function, vm::Var};
use crate::{
    game::Game,
    gml::{self, Context},
};
use minipc::windows::case_table;

fn text(args: &[Var], i: usize) -> String {
    match args.get(i) {
        Some(Var::Str(s)) => String::from_utf8_lossy(s.as_ref()).into_owned(),
        Some(Var::Real(r)) => gml::value::gms_real_string(*r),
        _ => String::new(),
    }
}

/// An argument's bytes: a string's own, or a number's text
fn bytes(args: &[Var], i: usize) -> Vec<u8> {
    match args.get(i) {
        Some(Var::Str(s)) => s.as_ref().to_vec(),
        _ => text(args, i).into_bytes(),
    }
}

fn real(args: &[Var], i: usize) -> gml::Result<f64> {
    args.get(i).map_or(Ok(0.0), Var::real)
}

/// An argument as a whole number: the real runner cuts a fraction off, so string_copy("abcd", 1.5, 2) is "ab"
/// (gmsref/reference.txt)
fn int(args: &[Var], i: usize) -> gml::Result<i32> {
    Ok(real(args, i)? as i32)
}

/// How many bytes the real runner reads as one character, from the character's first byte. A byte from 0x80 up starts
/// a character of two bytes, or of three if it has the bit 0x20, and the others are a character each. So a character
/// of four bytes (U+10000 and up) is one of three and the start of another: "😀b" (F0 9F 98 80 62) is U+07D8, then
/// U+0022 from 80 and 62. A character the string ends in the middle of gets zeros for its missing bytes, so "\xC3"
/// is U+00C0 (gmsref/reference.txt).
fn char_len(lead: u8) -> usize {
    match lead {
        0..=0x7F => 1,
        _ if lead & 0x20 == 0 => 2,
        _ => 3,
    }
}

/// The character starting at byte `i` (see `char_len`)
fn char_at(s: &[u8], i: usize) -> u32 {
    let lead = u32::from(s[i]);
    let more = |k: usize| u32::from(s.get(i + k).copied().unwrap_or(0) & 0x3F);
    match lead {
        0..=0x7F => lead,
        _ if lead & 0x20 == 0 => (lead & 0x1F) << 6 | more(1),
        _ => (lead & 0x0F) << 12 | more(1) << 6 | more(2),
    }
}

/// Where each character of a string starts (see `char_len`)
fn char_starts(s: &[u8]) -> impl Iterator<Item = usize> + '_ {
    let mut i = 0;
    std::iter::from_fn(move || {
        let at = i;
        i += char_len(*s.get(at)?);
        Some(at)
    })
}

/// The characters of a string (see `char_len`)
fn gms_chars(s: &[u8]) -> impl Iterator<Item = u32> + '_ {
    char_starts(s).map(move |at| char_at(s, at))
}

/// Where character `index` (from 0) of a string starts, or where the string ends if it has no such character
fn char_offset(s: &[u8], index: usize) -> usize {
    char_starts(s).nth(index).unwrap_or(s.len())
}

/// Writes a character as UTF-8 the way the real runner does: from U+0800 up in three bytes, keeping only the lowest 16
/// bits, so chr(128512) (U+1F600) is EF 98 80 (gmsref/reference.txt)
fn push_char(out: &mut Vec<u8>, c: u32) {
    match c {
        0..=0x7F => out.push(c as u8),
        0x80..=0x7FF => out.extend([0xC0 | (c >> 6) as u8, 0x80 | (c & 0x3F) as u8]),
        _ => out.extend([0xE0 | (c >> 12 & 0x0F) as u8, 0x80 | (c >> 6 & 0x3F) as u8, 0x80 | (c & 0x3F) as u8]),
    }
}

fn from_chars(chars: impl Iterator<Item = u32>) -> Var {
    let mut out = Vec::new();
    for c in chars {
        push_char(&mut out, c);
    }
    c_string(out)
}

/// A string as far as its first zero byte: the real runner's strings end there. So a character read as U+0000 (as
/// the end of "a😀" is, see `char_len`) ends a string written again from characters: string_insert("x", "a😀", 9) is
/// "a" and U+07D8, without the "x" (gmsref/reference.txt).
fn c_string(mut out: Vec<u8>) -> Var {
    if let Some(end) = out.iter().position(|&b| b == 0) {
        out.truncate(end);
    }
    Var::Str(out.into())
}

/// A string's characters (see `char_len`)
fn chars_of(s: &[u8]) -> Vec<u32> {
    gms_chars(s).collect()
}

/// The number of characters
fn string_length(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    Ok(Var::Real(char_starts(&bytes(&args, 0)).count() as f64))
}

/// The character at `index` (from 1; below 1 is the first), written again as UTF-8, so it can change: the second
/// character of "a😀b" is U+07D8 (DF 98)
fn string_char_at(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let s = bytes(&args, 0);
    let index = (int(&args, 1)? - 1).max(0) as usize;
    let c = char_starts(&s).nth(index).map(|at| char_at(&s, at));
    Ok(from_chars(c.into_iter()))
}

/// `count` characters from `index` (from 1; below 1 is the first): the string's own bytes, not written again
fn string_copy(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let s = bytes(&args, 0);
    let index = (int(&args, 1)? - 1).max(0) as usize;
    let count = int(&args, 2)?.max(0) as usize;
    let start = char_offset(&s, index);
    let end = start + char_offset(&s[start..], count);
    Ok(Var::Str(s[start..end].to_vec().into()))
}

/// The string without `count` characters from `index` (from 1). The characters before keep their own bytes, and the
/// ones after are written again as UTF-8: string_delete("a😀bc", 3, 1) is 61 F0 9F 98 63, but string_delete("a😀bc",
/// 2, 1) is 61 22 63. Unchanged if `index` is below 1 or past the end, or `count` is below 1 (gmsref/reference.txt).
fn string_delete(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let s = bytes(&args, 0);
    let (index, count) = (int(&args, 1)?, int(&args, 2)?);
    let starts: Vec<usize> = char_starts(&s).collect();
    if index < 1 || count < 1 || index as usize > starts.len() {
        return Ok(Var::Str(s.into()))
    }
    let start = index as usize - 1;
    let mut out = s[..starts[start]].to_vec();
    for &at in starts.iter().skip(start + count as usize) {
        push_char(&mut out, char_at(&s, at));
    }
    Ok(c_string(out))
}

/// Puts one string, as its own bytes, into another before the character at `index` (from 1; below 1 is the start,
/// past the end is the end), whose characters are written again as UTF-8: string_insert("😀", "ab", 2) keeps the
/// emoji's four bytes, but string_insert("x", "a😀", 0) is 78 61 DF 98 (see `c_string`)
fn string_insert(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let (sub, s) = (bytes(&args, 0), bytes(&args, 1));
    let chars = chars_of(&s);
    let at = ((int(&args, 2)? as i64 - 1).max(0) as usize).min(chars.len());
    let mut out = Vec::with_capacity(s.len() + sub.len());
    for &c in &chars[..at] {
        push_char(&mut out, c);
    }
    out.extend_from_slice(&sub);
    for &c in &chars[at..] {
        push_char(&mut out, c);
    }
    Ok(c_string(out))
}

/// Where one string first is in another, counting characters from 1 (0 if it isn't there, or is empty). It compares
/// characters (see `char_len`), not bytes: '"' is the third character of "a😀bc" (read from 80 62), and "😀" (U+07D8
/// and U+0000) isn't in "a😀b😀c" (gmsref/reference.txt).
fn string_pos(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let (sub, s) = (chars_of(&bytes(&args, 0)), chars_of(&bytes(&args, 1)));
    if sub.is_empty() {
        return Ok(Var::Real(0.0))
    }
    let found = (0..s.len()).position(|i| s[i..].starts_with(&sub));
    Ok(Var::Real(found.map_or(0, |i| i + 1) as f64))
}

/// How many times one string is in another, counting ones that overlap (string_count("aa", "aaaa") is 3), comparing
/// characters as string_pos does
fn string_count(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let (sub, s) = (chars_of(&bytes(&args, 0)), chars_of(&bytes(&args, 1)));
    if sub.is_empty() {
        return Ok(Var::Real(0.0))
    }
    Ok(Var::Real((0..s.len()).filter(|&i| s[i..].starts_with(&sub)).count() as f64))
}

/// string_replace (`all` false) and string_replace_all: comparing characters as string_pos does, from where the last
/// one ended. If it replaces any, the string is written again as UTF-8 from its characters, with the new string's own
/// bytes where it replaced (so "a😀bc" with '"' replaced by "Q" is 61 DF 98 51 63, but "a-b" with "-" replaced by "😀"
/// keeps the emoji's four bytes); if not, it keeps its own bytes (gmsref/reference.txt).
fn replace(args: &[Var], all: bool) -> Var {
    let s = bytes(args, 0);
    let (chars, sub, new) = (chars_of(&s), chars_of(&bytes(args, 1)), bytes(args, 2));
    if sub.is_empty() {
        return Var::Str(s.into())
    }
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    let mut replaced = false;
    while i < chars.len() {
        if (all || !replaced) && chars[i..].starts_with(&sub) {
            out.extend_from_slice(&new);
            i += sub.len();
            replaced = true;
        } else {
            push_char(&mut out, chars[i]);
            i += 1;
        }
    }
    if replaced { c_string(out) } else { Var::Str(s.into()) }
}

fn string_replace(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    Ok(replace(&args, false))
}

fn string_replace_all(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    Ok(replace(&args, true))
}

/// The characters of a string that are A to Z or a to z (letters), 0 to 9 (digits), or either
fn keep_chars(args: &[Var], letters: bool, digits: bool) -> Var {
    let s = bytes(args, 0);
    from_chars(gms_chars(&s).filter(|&c| {
        let c = char::from_u32(c).unwrap_or('\0');
        (letters && c.is_ascii_alphabetic()) || (digits && c.is_ascii_digit())
    }))
}

fn string_letters(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    Ok(keep_chars(&args, true, false))
}

fn string_digits(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    Ok(keep_chars(&args, false, true))
}

fn string_lettersdigits(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    Ok(keep_chars(&args, true, true))
}

/// The character with this code (see `push_char`), or "" for 0
fn chr(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let code = real(&args, 0)? as i64;
    let mut out = Vec::new();
    if let Some(c) = u32::try_from(code).ok().filter(|&c| c > 0) {
        push_char(&mut out, c);
    }
    Ok(Var::Str(out.into()))
}

/// The code of the first character (see `char_len`), or 0 for an empty string
fn ord(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let s = bytes(&args, 0);
    Ok(Var::Real(if s.is_empty() { 0.0 } else { f64::from(char_at(&s, 0)) }))
}

/// A byte of the string, from 1, as a signed number (the second byte of "日" is -105). Below 1 is the first byte, and
/// past the end the last (gmsref/reference.txt).
fn string_byte_at(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let s = bytes(&args, 0);
    let index = ((real(&args, 1)? as i64 - 1).max(0) as usize).min(s.len().saturating_sub(1));
    Ok(Var::Real(s.get(index).map_or(0, |&b| b as i8) as f64))
}

/// What string_upper (upper) or string_lower turns a character into, as the real runner does on a Japanese Windows
/// (gmsref/reference.txt). From U+0100 up, it's a table of what the real runner did to each character. Below that,
/// only a to z change case, apart from string_upper's à to ü (but ÷), which all become spaces: the runner turns those
/// with the C library's toupper, in the system's code page, where they start two-byte characters.
fn change_case(c: u32, upper: bool) -> u32 {
    match c {
        0x61..=0x7A if upper => c - 32,
        0x41..=0x5A if !upper => c + 32,
        0xE0..=0xFC if upper && c != 0xF7 => 0x20,
        0..=0xFF => c,
        _ => {
            let table: &[(u16, u16, u16, i32)] = if upper { &case_table::UPPER } else { &case_table::LOWER };
            let i = table.partition_point(|&(_, end, _, _)| u32::from(end) < c);
            match table.get(i) {
                Some(&(start, _, stride, delta))
                    if c >= u32::from(start) && (c - u32::from(start)) % u32::from(stride) == 0 =>
                {
                    (c as i32 + delta) as u32
                },
                _ => c,
            }
        },
    }
}

fn string_upper(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    Ok(from_chars(gms_chars(&bytes(&args, 0)).map(|c| change_case(c, true))))
}

fn string_lower(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    Ok(from_chars(gms_chars(&bytes(&args, 0)).map(|c| change_case(c, false))))
}

/// The string function with this name, if GameMaker: Studio's works differently from OpenGMK's
pub fn find(name: &str) -> Option<Function> {
    Some(Function(match name {
        "string_length" => string_length,
        "string_char_at" => string_char_at,
        "string_copy" => string_copy,
        "string_delete" => string_delete,
        "string_insert" => string_insert,
        "string_pos" => string_pos,
        "string_count" => string_count,
        "string_replace" => string_replace,
        "string_replace_all" => string_replace_all,
        "string_letters" => string_letters,
        "string_digits" => string_digits,
        "string_lettersdigits" => string_lettersdigits,
        "chr" => chr,
        "ord" => ord,
        "string_byte_at" => string_byte_at,
        "string_upper" => string_upper,
        "string_lower" => string_lower,
        _ => return None,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(v: Var) -> String {
        match v {
            Var::Str(s) => s.as_ref().iter().map(|b| format!("{:02x}", b)).collect(),
            _ => panic!("not a string"),
        }
    }

    // From the real runner's log (gmsref/expected/reftest.txt, group str4)
    #[test]
    fn utf8_like_the_real_runner() {
        let emoji = "a😀b".as_bytes();
        assert_eq!(char_starts(emoji).count(), 3);
        assert_eq!(gms_chars(emoji).collect::<Vec<_>>(), [0x61, 0x7D8, 0x22]);
        assert_eq!(char_starts("🎵xyz".as_bytes()).count(), 3);
        assert_eq!(char_starts(b"\xB5xyz").count(), 2);
        assert_eq!(char_at(b"\xC3", 0), 192);
        assert_eq!(gms_chars(b"a\xE2\x82").nth(1), Some(0x2080));
        let mut out = Vec::new();
        push_char(&mut out, 128512);
        push_char(&mut out, 0xD800);
        assert_eq!(out, b"\xEF\x98\x80\xED\xA0\x80");
        let args = |s: &[u8], sub: &[u8], new: &[u8]| {
            vec![Var::Str(s.to_vec().into()), Var::Str(sub.to_vec().into()), Var::Str(new.to_vec().into())]
        };
        assert_eq!(hex(replace(&args(emoji, b"b", b"c"), true)), "61f09f988062");
        assert_eq!(hex(replace(&args(b"abab", b"b", b"xy"), true)), "617879617879");
        assert_eq!(hex(replace(&args(b"abab", b"b", b"xy"), false)), "6178796162");
        assert_eq!(hex(keep_chars(&[Var::Str("a😀b1".as_bytes().to_vec().into())], true, true)), "6131");
    }
}
