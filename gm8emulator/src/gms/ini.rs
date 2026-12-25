//! GameMaker: Studio's ini files, and numbers in text files (IWannaOpen).
//!
//! Checked against the real runner (GameMaker: Studio 1.4.1804) in a test game (gmsref/reference.txt):
//! - An ini file is a list of sections, each a list of keys, and a new section or key goes at the front. Reading a file
//!   builds the lists the same way, so they come out the other way round when it's written again.
//! - It's written as `[Section]` and `Key="value"` lines, each ending in CR LF.
//! - ini_write_real writes the number as C's "%f" does ("0.500000"), and ini_read_real reads a number at the start of
//!   the value as C's atof does (0 if there's none).
//! - ini_close gives the file's text.
//! - file_text_write_real writes the number as C's "%g" does (with a three-digit exponent, "1.23457e+011"), then a
//!   space. file_text_read_real skips white space, reads a number, and leaves the file just after it.

use super::vm::{error, Var};
use crate::{
    game::Game,
    gml::{self, Context},
};
use std::io::{BufRead, Read, Seek, SeekFrom};

struct Section {
    name: Vec<u8>,
    keys: Vec<(Vec<u8>, Vec<u8>)>,
}

/// An open ini file
pub struct Ini {
    sections: Vec<Section>,
    /// Where it's written when it's closed (none if it was opened from a string)
    path: Option<String>,
}

fn trim(mut s: &[u8]) -> &[u8] {
    while let [b' ' | b'\t', rest @ ..] = s {
        s = rest;
    }
    while let [rest @ .., b' ' | b'\t'] = s {
        s = rest;
    }
    s
}

impl Ini {
    fn parse(text: &[u8], path: Option<String>) -> Self {
        let mut ini = Self { sections: Vec::new(), path };
        let mut section: Option<Vec<u8>> = None;
        for line in text.split(|&c| c == b'\n') {
            let line = trim(line.strip_suffix(b"\r").unwrap_or(line));
            match line {
                [] | [b';' | b'#', ..] => (),
                [b'[', rest @ ..] => {
                    let name = rest.split(|&c| c == b']').next().unwrap_or_default();
                    ini.section_mut(name);
                    section = Some(name.to_vec());
                },
                _ => {
                    let (Some(name), Some(at)) = (&section, line.iter().position(|&c| c == b'=')) else { continue };
                    let key = trim(&line[..at]);
                    let mut value = trim(&line[at + 1..]);
                    if let [b'"', inner @ .., b'"'] = value {
                        value = inner;
                    }
                    let name = name.clone();
                    ini.set(&name, key, value);
                },
            }
        }
        ini
    }

    fn text(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for section in &self.sections {
            out.push(b'[');
            out.extend(&section.name);
            out.extend(b"]\r\n");
            for (key, value) in &section.keys {
                out.extend(key);
                out.extend(b"=\"");
                out.extend(value);
                out.extend(b"\"\r\n");
            }
        }
        out
    }

    fn section(&self, name: &[u8]) -> Option<&Section> {
        self.sections.iter().find(|s| s.name == name)
    }

    /// The section, put at the front if it's new
    fn section_mut(&mut self, name: &[u8]) -> &mut Section {
        let at = match self.sections.iter().position(|s| s.name == name) {
            Some(at) => at,
            None => {
                self.sections.insert(0, Section { name: name.to_vec(), keys: Vec::new() });
                0
            },
        };
        &mut self.sections[at]
    }

    fn get(&self, section: &[u8], key: &[u8]) -> Option<&[u8]> {
        self.section(section)?.keys.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_slice())
    }

    /// Gives a key its value, putting it at the front of its section if it's new
    fn set(&mut self, section: &[u8], key: &[u8], value: &[u8]) {
        let section = self.section_mut(section);
        match section.keys.iter_mut().find(|(k, _)| k == key) {
            Some((_, v)) => *v = value.to_vec(),
            None => section.keys.insert(0, (key.to_vec(), value.to_vec())),
        }
    }
}

/// The number at the start of some text as C's strtod reads it, and how many bytes it took (0 if there's none)
pub fn c_number(text: &[u8]) -> (f64, usize) {
    let digits = |from: usize| text[from.min(text.len())..].iter().take_while(|c| c.is_ascii_digit()).count();
    let mut end = usize::from(matches!(text.first(), Some(b'+' | b'-')));
    let whole = digits(end);
    end += whole;
    let mut fraction = 0;
    if text.get(end) == Some(&b'.') {
        fraction = digits(end + 1);
        if whole + fraction > 0 {
            end += 1 + fraction;
        }
    }
    if whole + fraction == 0 {
        return (0.0, 0)
    }
    if matches!(text.get(end), Some(b'e' | b'E')) {
        let sign = usize::from(matches!(text.get(end + 1), Some(b'+' | b'-')));
        let exponent = digits(end + 1 + sign);
        if exponent > 0 {
            end += 1 + sign + exponent;
        }
    }
    let number = std::str::from_utf8(&text[..end]).unwrap_or("0");
    let number = number.strip_prefix('+').unwrap_or(number);
    (number.parse().unwrap_or(0.0), end)
}

/// A number as C's atof reads it: after any white space, 0 if there's no number
fn c_atof(text: &[u8]) -> f64 {
    let skip = text.iter().take_while(|c| c.is_ascii_whitespace() || **c == 0x0b).count();
    c_number(&text[skip..]).0
}

/// A number as C's "%g" writes it, with Microsoft's three-digit exponent
pub fn c_g(value: f64) -> String {
    if value.is_nan() {
        return if value.is_sign_negative() { "-1.#IND".into() } else { "1.#QNAN".into() }
    }
    if value.is_infinite() {
        return if value < 0.0 { "-1.#INF".into() } else { "1.#INF".into() }
    }
    if value == 0.0 {
        return if value.is_sign_negative() { "-0".into() } else { "0".into() }
    }
    let scientific = format!("{:.5e}", value);
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let strip = |s: &str| -> String {
        if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s.to_string() }
    };
    if exponent < -4 || exponent >= 6 {
        format!("{}e{}{:03}", strip(mantissa), if exponent < 0 { '-' } else { '+' }, exponent.abs())
    } else {
        strip(&format!("{:.*}", (5 - exponent) as usize, value))
    }
}

fn text_arg(args: &[Var], i: usize) -> Vec<u8> {
    match args.get(i) {
        Some(Var::Str(s)) => s.as_ref().to_vec(),
        Some(Var::Real(r)) => crate::gml::value::gms_real_string(*r).into_bytes(),
        _ => Vec::new(),
    }
}

fn open(game: &mut Game) -> gml::Result<&mut Option<Ini>> {
    Ok(&mut game.gms.as_mut().ok_or_else(|| error("this isn't a GameMaker: Studio game".into()))?.state.ini)
}

fn opened(game: &mut Game) -> gml::Result<&mut Ini> {
    open(game)?.as_mut().ok_or_else(|| error("no ini file is open".into()))
}

fn ini_open(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let name = String::from_utf8_lossy(&text_arg(&args, 0)).into_owned();
    let path = gml::file::to_path(&name).into_owned();
    let text = std::fs::read(&path).unwrap_or_default();
    *open(game)? = Some(Ini::parse(&text, Some(path)));
    Ok(Var::Real(0.0))
}

fn ini_open_from_string(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let text = text_arg(&args, 0);
    *open(game)? = Some(Ini::parse(&text, None));
    Ok(Var::Real(0.0))
}

/// Writes the file, and gives its text
fn ini_close(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let _ = args;
    let Some(ini) = open(game)?.take() else { return Ok(Var::from("")) };
    let text = ini.text();
    if let Some(path) = &ini.path {
        if let Some(parent) = std::path::Path::new(path).parent() {
            if !parent.as_os_str().is_empty() && !parent.exists() {
                let _ = std::fs::create_dir_all(parent);
            }
        }
        std::fs::write(path, &text).map_err(|e| error(format!("ini_close: {}", e)))?;
    }
    Ok(Var::Str(text.into()))
}

fn ini_read_string(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let (section, key) = (text_arg(&args, 0), text_arg(&args, 1));
    let ini = opened(game)?;
    Ok(Var::Str(ini.get(&section, &key).map_or_else(|| text_arg(&args, 2), <[u8]>::to_vec).into()))
}

fn ini_read_real(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let (section, key) = (text_arg(&args, 0), text_arg(&args, 1));
    let ini = opened(game)?;
    match ini.get(&section, &key) {
        Some(value) => Ok(Var::Real(c_atof(value))),
        None => Ok(Var::Real(args.get(2).map_or(Ok(0.0), Var::real)?)),
    }
}

fn ini_write_string(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let (section, key, value) = (text_arg(&args, 0), text_arg(&args, 1), text_arg(&args, 2));
    opened(game)?.set(&section, &key, &value);
    Ok(Var::Real(0.0))
}

fn ini_write_real(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let (section, key) = (text_arg(&args, 0), text_arg(&args, 1));
    let value = format!("{:.6}", args.get(2).map_or(Ok(0.0), Var::real)?);
    opened(game)?.set(&section, &key, value.as_bytes());
    Ok(Var::Real(0.0))
}

fn ini_key_exists(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let (section, key) = (text_arg(&args, 0), text_arg(&args, 1));
    Ok(Var::from(opened(game)?.get(&section, &key).is_some()))
}

fn ini_section_exists(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let section = text_arg(&args, 0);
    Ok(Var::from(opened(game)?.section(&section).is_some()))
}

fn ini_key_delete(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let (section, key) = (text_arg(&args, 0), text_arg(&args, 1));
    let ini = opened(game)?;
    if let Some(section) = ini.sections.iter_mut().find(|s| s.name == section) {
        section.keys.retain(|(k, _)| *k != key);
    }
    Ok(Var::Real(0.0))
}

fn ini_section_delete(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let section = text_arg(&args, 0);
    opened(game)?.sections.retain(|s| s.name != section);
    Ok(Var::Real(0.0))
}

fn text_file<'a>(game: &'a mut Game, args: &[Var]) -> gml::Result<&'a mut gml::file::TextHandle> {
    let handle = args.first().map_or(Ok(-1.0), Var::real)? as i32;
    game.text_files.get_mut(handle - 1).ok_or_else(|| error(format!("text file {} isn't open", handle)))
}

fn file_text_write_real(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let text = c_g(args.get(1).map_or(Ok(0.0), Var::real)?) + " ";
    text_file(game, &args)?.write_string(text.as_bytes()).map_err(|e| error(format!("file_text_write_real: {}", e)))?;
    Ok(Var::Real(0.0))
}

fn file_text_read_real(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let file = text_file(game, &args)?.reader().map_err(|e| error(format!("file_text_read_real: {}", e)))?;
    let read = |file: &mut std::io::BufReader<std::fs::File>| -> std::io::Result<f64> {
        let start = file.stream_position()?;
        // C's "%f" of the biggest number is 316 characters
        let mut buf = vec![0u8; 400];
        let mut len = 0;
        while len < buf.len() {
            match file.read(&mut buf[len..])? {
                0 => break,
                n => len += n,
            }
        }
        let text = &buf[..len];
        let skip = text.iter().take_while(|c| c.is_ascii_whitespace() || **c == 0x0b).count();
        let (value, used) = c_number(&text[skip..]);
        file.seek(SeekFrom::Start(start + if used > 0 { (skip + used) as u64 } else { 0 }))?;
        Ok(value)
    };
    Ok(Var::Real(read(file).map_err(|e| error(format!("file_text_read_real: {}", e)))?))
}

/// Writes a string, with each line feed (10) that doesn't come after a carriage return (13) written as both: the real
/// runner wrote "a\rb\nc\r\nd" as "a\rb\r\nc\r\nd" (gmsref/reference.txt)
fn file_text_write_string(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let text = match args.get(1) {
        Some(Var::Str(s)) => s.as_ref().to_vec(),
        Some(Var::Real(r)) => gml::value::gms_real_string(*r).into_bytes(),
        _ => Vec::new(),
    };
    let mut out = Vec::with_capacity(text.len());
    for (i, &b) in text.iter().enumerate() {
        if b == b'\n' && (i == 0 || text[i - 1] != b'\r') {
            out.push(b'\r');
        }
        out.push(b);
    }
    text_file(game, &args)?.write_string(&out).map_err(|e| error(format!("file_text_write_string: {}", e)))?;
    Ok(Var::Real(0.0))
}

/// Reads as far as the end of the line, which a carriage return (13) ends as well as a line feed: the real runner read
/// "a\rb\r\n" as "a" (gmsref/reference.txt). What ends it is left to read, as OpenGMK leaves it.
fn file_text_read_string(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let file = text_file(game, &args)?.reader().map_err(|e| error(format!("file_text_read_string: {}", e)))?;
    let read = |file: &mut std::io::BufReader<std::fs::File>| -> std::io::Result<Vec<u8>> {
        let mut out = Vec::new();
        loop {
            let buf = file.fill_buf()?;
            if buf.is_empty() {
                break
            }
            if let Some(end) = buf.iter().position(|&b| b == b'\r' || b == b'\n') {
                out.extend_from_slice(&buf[..end]);
                file.consume(end);
                break
            }
            let len = buf.len();
            out.extend_from_slice(buf);
            file.consume(len);
        }
        Ok(out)
    };
    Ok(Var::Str(read(file).map_err(|e| error(format!("file_text_read_string: {}", e)))?.into()))
}

/// The ini or text file function with this name, if GameMaker: Studio's works differently from OpenGMK's
pub fn find(name: &str) -> Option<super::kernel::Function> {
    Some(super::kernel::Function(match name {
        "ini_open" => ini_open,
        "ini_open_from_string" => ini_open_from_string,
        "ini_close" => ini_close,
        "ini_read_string" => ini_read_string,
        "ini_read_real" => ini_read_real,
        "ini_write_string" => ini_write_string,
        "ini_write_real" => ini_write_real,
        "ini_key_exists" => ini_key_exists,
        "ini_section_exists" => ini_section_exists,
        "ini_key_delete" => ini_key_delete,
        "ini_section_delete" => ini_section_delete,
        "file_text_write_real" => file_text_write_real,
        "file_text_read_real" => file_text_read_real,
        "file_text_write_string" => file_text_write_string,
        "file_text_read_string" => file_text_read_string,
        _ => return None,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the real runner wrote and read (ini in gmsref/reference.txt)
    #[test]
    fn numbers_as_c_writes_and_reads_them() {
        assert_eq!(c_g(1.0 / 3.0), "0.333333");
        assert_eq!(c_g(16.0), "16");
        assert_eq!(c_g(-0.5), "-0.5");
        assert_eq!(c_g(123456789012.0), "1.23457e+011");
        assert_eq!(c_g(0.0001), "0.0001");
        assert_eq!(c_g(0.00001), "1e-005");
        assert_eq!(c_g(999999.5), "1e+006");
        assert_eq!(c_number(b"1.23457e+011 "), (123457000000.0, 12));
        assert_eq!(c_number(b"-0.5 \r\n"), (-0.5, 4));
        assert_eq!(c_number(b"abc"), (0.0, 0));
        assert_eq!(c_number(b"5e"), (5.0, 1));
        assert_eq!(c_atof(b"12.5"), 12.5);
    }

    #[test]
    fn sections_and_keys_go_at_the_front() {
        let mut ini = Ini::parse(b"", None);
        ini.set(b"Settings", b"Volume", b"0.500000");
        ini.set(b"Settings", b"Name", b"abc");
        ini.set(b"Controls", b"Jump", b"16.000000");
        ini.set(b"Other", b"Spaces", b"  a b  ");
        let text = ini.text();
        assert_eq!(
            text,
            b"[Other]\r\nSpaces=\"  a b  \"\r\n[Controls]\r\nJump=\"16.000000\"\r\n[Settings]\r\nName=\"abc\"\r\n\
              Volume=\"0.500000\"\r\n"
        );
        let again = Ini::parse(&text, None);
        assert_eq!(
            again.text(),
            b"[Settings]\r\nVolume=\"0.500000\"\r\nName=\"abc\"\r\n[Controls]\r\nJump=\"16.000000\"\r\n[Other]\r\n\
              Spaces=\"  a b  \"\r\n"
        );
    }
}
