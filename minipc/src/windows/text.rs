//! Text: code pages, letters, and how Windows writes numbers and dates.
//!
//! This is a Japanese Windows, whose text in single bytes is in code page 932 (Shift JIS), because the runner that ours
//! was compared with ran on one. GameMaker's own texts are in UTF-8, and don't depend on that.

use super::{case_table, error, functions, Pc};
use crate::memory::Memory;
use encoding_rs::{SHIFT_JIS, WINDOWS_1252};

const UTF_8: u32 = 65001;
const JAPANESE: u32 = 932;
/// Japanese (Japan)
const LANGUAGE: u32 = 0x411;

/// The code page that a number stands for
fn page(number: u32) -> u32 {
    match number {
        // The system's, for programs, files and threads
        0..=3 => JAPANESE,
        _ => number,
    }
}

/// Text in a code page as 16-bit letters
pub(super) fn decode(number: u32, text: &[u8]) -> Vec<u16> {
    match page(number) {
        UTF_8 => String::from_utf8_lossy(text).encode_utf16().collect(),
        JAPANESE => decode_japanese(text),
        _ => WINDOWS_1252.decode_without_bom_handling(text).0.encode_utf16().collect(),
    }
}

fn decode_japanese(text: &[u8]) -> Vec<u16> {
    let mut letters = Vec::with_capacity(text.len());
    let mut at = 0;
    while let Some(&byte) = text.get(at) {
        at += 1;
        letters.push(match byte {
            0..=0x80 | 0xa0 => byte.into(),
            0xa1..=0xdf => 0xff61 + u16::from(byte - 0xa1),
            0xfd..=0xff => 0xf8f1 + u16::from(byte - 0xfd),
            // The first of two bytes
            _ => match text.get(at) {
                Some(&second @ 1..) => {
                    at += 1;
                    let bytes = [byte, second];
                    let letter = SHIFT_JIS.decode_without_bom_handling_and_without_replacement(&bytes);
                    let mut units = letter.iter().flat_map(|text| text.encode_utf16());
                    match (units.next(), units.next()) {
                        (Some(unit), None) => unit,
                        _ => 0x30fb,
                    }
                },
                _ => 0x30fb,
            },
        });
    }
    letters
}

/// 16-bit letters as text in a code page, and whether there were some that it doesn't have. Those become similar ones
/// if `similar` allows that, or question marks.
pub(super) fn encode(number: u32, letters: &[u16], similar: bool) -> (Vec<u8>, bool) {
    let mut text = Vec::with_capacity(letters.len());
    let mut missing = false;
    let mut place = [0; 4];
    for letter in char::decode_utf16(letters.iter().copied()) {
        let letter = letter.unwrap_or('\u{fffd}');
        let code = letter as u32;
        match (page(number), code) {
            (UTF_8, _) => text.extend_from_slice(letter.encode_utf8(&mut place).as_bytes()),
            (_, 0..=0x7f) => text.push(code as u8),
            (JAPANESE, 0x80 | 0xa0) => text.push(code as u8),
            (JAPANESE, 0xff61..=0xff9f) => text.push((code - 0xff61) as u8 + 0xa1),
            (JAPANESE, 0xf8f1..=0xf8f3) => text.push((code - 0xf8f1) as u8 + 0xfd),
            // For letters that people make themselves
            (JAPANESE, 0xe000..=0xe757) => {
                let (row, column) = ((code - 0xe000) / 188, (code - 0xe000) % 188);
                text.push(0xf0 + row as u8);
                text.push(if column < 63 { 0x40 } else { 0x41 } + column as u8);
            },
            (to, _) => {
                let encoding = if to == JAPANESE { SHIFT_JIS } else { WINDOWS_1252 };
                let (bytes, _, lost) = encoding.encode(letter.encode_utf8(&mut place));
                match similar_letter(code) {
                    _ if !lost => text.extend_from_slice(&bytes),
                    Some(bytes) if similar && to == JAPANESE => text.extend_from_slice(bytes),
                    _ => {
                        missing = true;
                        text.extend(std::iter::repeat(b'?').take(letter.len_utf16()));
                    },
                }
            },
        }
    }
    (text, missing)
}

/// What Windows uses in code page 932 for western letters that aren't in there
fn similar_letter(code: u32) -> Option<&'static [u8]> {
    Some(match code {
        0xa1 => b"!",
        0xa2 => &[0x81, 0x91],
        0xa3 => &[0x81, 0x92],
        0xa5 => b"\\",
        0xa6 => b"|",
        0xa9 => b"c",
        0xaa => b"a",
        0xab => &[0x81, 0xe1],
        0xac => &[0x81, 0xca],
        0xad => b"-",
        0xae => b"R",
        0xaf => &[0x81, 0x50],
        0xb2 => b"2",
        0xb3 => b"3",
        0xb5 => &[0x83, 0xca],
        0xb7 => &[0x81, 0x45],
        0xb8 => &[0x81, 0x43],
        0xb9 => b"1",
        0xba => b"o",
        0xbb => &[0x81, 0xe2],
        0xc0..=0xc6 => b"A",
        0xc7 => b"C",
        0xc8..=0xcb => b"E",
        0xcc..=0xcf => b"I",
        0xd0 => b"D",
        0xd1 => b"N",
        0xd2..=0xd6 | 0xd8 => b"O",
        0xd9..=0xdc => b"U",
        0xdd => b"Y",
        0xde => b"T",
        0xdf => b"s",
        0xe0..=0xe6 => b"a",
        0xe7 => b"c",
        0xe8..=0xeb => b"e",
        0xec..=0xef => b"i",
        0xf0 => b"d",
        0xf1 => b"n",
        0xf2..=0xf6 | 0xf8 => b"o",
        0xf9..=0xfc => b"u",
        0xfd | 0xff => b"y",
        0xfe => b"t",
        _ => return None,
    })
}

/// A letter in upper or lower case, in the way of Windows
pub(super) fn change_case(letter: u16, upper: bool) -> u16 {
    match letter {
        0x61..=0x7a | 0xe0..=0xf6 | 0xf8..=0xfe if upper => letter - 32,
        0x41..=0x5a | 0xc0..=0xd6 | 0xd8..=0xde if !upper => letter + 32,
        0xff if upper => 0x178,
        0..=0xff => letter,
        _ => {
            let table: &[(u16, u16, u16, i32)] = if upper { &case_table::UPPER } else { &case_table::LOWER };
            match table.get(table.partition_point(|&(_, end, _, _)| end < letter)) {
                Some(&(start, _, stride, by)) if letter >= start && (letter - start) % stride == 0 => {
                    (i32::from(letter) + by) as u16
                },
                _ => letter,
            }
        },
    }
}

/// What a letter is, as GetStringType tells it
fn letter_kind(letter: u16) -> u16 {
    const UPPER: u16 = 1;
    const LOWER: u16 = 2;
    const DIGIT: u16 = 4;
    const SPACE: u16 = 8;
    const PUNCTUATION: u16 = 0x10;
    const CONTROL: u16 = 0x20;
    const BLANK: u16 = 0x40;
    const HEXADECIMAL: u16 = 0x80;
    const ALPHABET: u16 = 0x100;
    const DEFINED: u16 = 0x200;
    let c = char::from_u32(letter.into()).unwrap_or('\u{fffd}');
    DEFINED
        | match c {
            '\t' => SPACE | CONTROL | BLANK,
            '\n'..='\r' | '\u{85}' => SPACE | CONTROL,
            ' ' | '\u{a0}' | '\u{3000}' => SPACE | BLANK,
            _ if c.is_control() => CONTROL,
            '0'..='9' => DIGIT | HEXADECIMAL,
            '\u{b2}' | '\u{b3}' | '\u{b9}' => DIGIT | PUNCTUATION,
            'a'..='f' => LOWER | HEXADECIMAL | ALPHABET,
            'A'..='F' => UPPER | HEXADECIMAL | ALPHABET,
            '０'..='９' => DIGIT,
            // (That's more than those that Unicode calls so)
            _ if c.is_uppercase() || change_case(letter, false) != letter => UPPER | ALPHABET,
            _ if c.is_lowercase() || change_case(letter, true) != letter => LOWER | ALPHABET,
            _ if c.is_alphabetic() => ALPHABET,
            _ if c.is_whitespace() => SPACE,
            _ => PUNCTUATION,
        }
}

const WEEKDAYS: [&str; 7] = ["日", "月", "火", "水", "木", "金", "土"];

/// What GetLocaleInfo tells
fn locale_text(kind: u32) -> Option<String> {
    let text = match kind & 0xffff {
        1 => "0411",
        2 => "日本語 (日本)",
        3 | 7 => "JPN",
        4 => "日本語",
        5 => "81",
        6 => "日本",
        8 => "日本",
        9 => "0411",
        0xb | 0x1004 => "932",
        0xc | 0xf => ",",
        0xe | 0x16 => ".",
        0x10 | 0x18 => "3;0",
        0x11 => "2",
        0x12 | 0x1a | 0x25 => "1",
        0x14 => "¥",
        0x15 => "JPY",
        0x17 => ",",
        0x1d => "/",
        0x1e => ":",
        0x1f => "yyyy/MM/dd",
        0x20 => "yyyy'年'M'月'd'日'",
        0x28 => "午前",
        0x29 => "午後",
        // (These start with Monday)
        day @ 0x2a..=0x30 => return Some(format!("{}曜日", WEEKDAYS[(day as usize - 0x2a + 1) % 7])),
        day @ 0x31..=0x37 => WEEKDAYS[(day as usize - 0x31 + 1) % 7],
        month @ 0x38..=0x43 => return Some(format!("{}月", month - 0x37)),
        month @ 0x44..=0x4f => return Some(format!("{}", month - 0x43)),
        0x50 => "",
        0x51 => "-",
        0x59 => "ja",
        0x5a => "JP",
        0x5c => "ja-JP",
        0x1001 => "Japanese",
        0x1002 => "Japan",
        0x1003 => "H:mm:ss",
        0x1005 | 0x100c => "0",
        _ => return None,
    };
    Some(text.into())
}

/// Fills in a pattern for dates and times, such as yyyy/MM/dd
fn write_date(pattern: &str, fields: [u16; 8]) -> String {
    let [year, month, weekday, day, hour, minute, second, _] = fields;
    let letters: Vec<char> = pattern.chars().collect();
    let mut text = String::new();
    let mut at = 0;
    while let Some(&letter) = letters.get(at) {
        let count = letters[at..].iter().take_while(|&&c| c == letter).count();
        let number = |n: u16| if count == 1 { n.to_string() } else { format!("{:02}", n) };
        let half = (hour + 11) % 12 + 1;
        at += count;
        text += &match letter {
            '\'' => {
                // Text as it is, up to the next one
                at -= count - 1;
                let length = letters[at..].iter().take_while(|&&c| c != '\'').count();
                let part = letters[at..at + length].iter().collect();
                at += length + 1;
                part
            },
            'y' if count <= 2 => format!("{:0width$}", year % 100, width = count),
            'y' => format!("{:04}", year),
            'M' if count > 2 => format!("{}{}", month, if count == 3 { "" } else { "月" }),
            'M' => number(month),
            'd' if count > 2 => {
                format!("{}{}", WEEKDAYS[usize::from(weekday) % 7], if count == 3 { "" } else { "曜日" })
            },
            'd' => number(day),
            'H' => number(hour),
            'h' => number(half),
            'm' => number(minute),
            's' => number(second),
            't' => if hour < 12 { "午前" } else { "午後" }.into(),
            'g' => String::new(),
            _ => std::iter::repeat(letter).take(count).collect(),
        };
    }
    text
}

impl Pc {
    pub(super) fn ansi_text(&self, at: u32) -> String {
        String::from_utf16_lossy(&decode(0, self.cpu.memory.text(at)))
    }

    pub(super) fn wide_text(&self, at: u32) -> String {
        self.cpu.memory.wide_string(at)
    }

    pub(super) fn to_ansi(&self, text: &str) -> Vec<u8> {
        encode(0, &text.encode_utf16().collect::<Vec<_>>(), true).0
    }

    /// Puts a text in new memory
    pub(super) fn new_ansi_text(&mut self, text: &str) -> u32 {
        let bytes = self.to_ansi(text);
        let address = self.allocate(bytes.len() as u32 + 1);
        self.cpu.memory.write_text(address, &bytes);
        address
    }

    pub(super) fn new_wide_text(&mut self, text: &str) -> u32 {
        let letters: Vec<u16> = text.encode_utf16().collect();
        let address = self.allocate(2 * letters.len() as u32 + 2);
        self.cpu.memory.write_wide(address, &letters);
        address
    }

    /// Writes as much of a text as there's room for, with a zero at the end, and returns how much that was without it.
    /// Sizes and lengths are in letters of the kind that's written.
    pub(super) fn put_text(&mut self, out: u32, size: u32, text: &str, wide: bool) -> u32 {
        if size == 0 || out == 0 {
            return 0
        }
        let most = size as usize - 1;
        if wide {
            let letters: Vec<u16> = text.encode_utf16().take(most).collect();
            self.cpu.memory.write_wide(out, &letters);
            letters.len() as u32
        } else {
            let mut bytes = self.to_ansi(text);
            bytes.truncate(most);
            self.cpu.memory.write_text(out, &bytes);
            bytes.len() as u32
        }
    }

    /// Writes a text if there's room for all of it, or else returns how much it needs, with the zero
    pub(super) fn put_text_or_length(&mut self, out: u32, size: u32, text: &str, wide: bool) -> u32 {
        let length = if wide { text.encode_utf16().count() } else { self.to_ansi(text).len() } as u32;
        if length < size && out != 0 { self.put_text(out, size, text, wide) } else { length + 1 }
    }

    /// Text that has a length, or ends with a zero if that's -1. The zero counts then.
    fn sized_wide(&self, text: u32, length: u32) -> Vec<u16> {
        if length as i32 >= 0 {
            (0..length).map(|n| self.cpu.memory.u16(text + 2 * n)).collect()
        } else {
            let mut letters = self.cpu.memory.wide(text);
            letters.push(0);
            letters
        }
    }

    fn sized_ansi(&self, text: u32, length: u32) -> Vec<u8> {
        if length as i32 >= 0 {
            self.cpu.memory.slice(text, length as usize).to_vec()
        } else {
            let mut bytes = self.cpu.memory.text(text).to_vec();
            bytes.push(0);
            bytes
        }
    }

    /// Writes letters without a zero, or tells how many there are if there's no room at all
    fn put_wide(&mut self, out: u32, size: u32, letters: &[u16]) -> u32 {
        if size == 0 {
            return letters.len() as u32
        }
        for (n, &letter) in (0..size).zip(letters) {
            self.cpu.memory.set(out + 2 * n, letter);
        }
        if letters.len() > size as usize {
            return self.fail(error::INSUFFICIENT_BUFFER, 0)
        }
        letters.len() as u32
    }

    fn put_bytes(&mut self, out: u32, size: u32, bytes: &[u8]) -> u32 {
        if size == 0 {
            return bytes.len() as u32
        }
        self.cpu.memory.write(out, &bytes[..bytes.len().min(size as usize)]);
        if bytes.len() > size as usize {
            return self.fail(error::INSUFFICIENT_BUFFER, 0)
        }
        bytes.len() as u32
    }

    fn map_letters(&self, flags: u32, letters: &[u16]) -> Vec<u16> {
        const LOWER: u32 = 0x100;
        const UPPER: u32 = 0x200;
        let change = |&letter: &u16| match flags & (LOWER | UPPER) {
            0 => letter,
            to => change_case(letter, to == UPPER),
        };
        letters.iter().map(change).collect()
    }

    /// Something that puts texts in the right order when it's compared byte by byte
    fn sort_key(&self, flags: u32, letters: &[u16]) -> Vec<u8> {
        const IGNORE_CASE: u32 = 1;
        let letters = letters.iter().filter(|&&letter| letter != 0);
        let mut key: Vec<u8> = letters.clone().flat_map(|&letter| change_case(letter, false).to_be_bytes()).collect();
        key.push(1);
        if flags & IGNORE_CASE == 0 {
            key.extend(letters.map(|&letter| if change_case(letter, false) == letter { 2 } else { 3 }));
        }
        key.push(0);
        key
    }

    fn compare(&self, flags: u32, a: &[u16], b: &[u16]) -> u32 {
        self.sort_key(flags, a).cmp(&self.sort_key(flags, b)) as u32 + 2
    }

    fn write_page_information(&mut self, number: u32, out: u32) -> bool {
        self.cpu.memory.fill(out, 20, 0);
        let (most, leads): (u32, &[u8]) = match page(number) {
            JAPANESE => (2, &[0x81, 0x9f, 0xe0, 0xfc]),
            UTF_8 => (4, &[]),
            _ => (1, &[]),
        };
        self.cpu.memory.set(out, most);
        self.cpu.memory.set(out + 4, b'?');
        self.cpu.memory.write(out + 6, leads);
        true
    }

    fn locale_information(&mut self, kind: u32, out: u32, size: u32, wide: bool) -> u32 {
        const AS_NUMBER: u32 = 0x2000_0000;
        let Some(text) = locale_text(kind) else { return self.fail(error::INVALID_PARAMETER, 0) };
        if kind & AS_NUMBER != 0 {
            let number: u32 = text.parse().unwrap_or(0);
            if size > 0 {
                self.cpu.memory.set(out, number);
            }
            return if wide { 2 } else { 4 }
        }
        let length = self.put_text_or_length(out, size, &text, wide);
        // (The zero counts here either way)
        if length < size { length + 1 } else { length }
    }

    /// GetDateFormat and GetTimeFormat
    fn format_date(
        &mut self,
        flags: u32,
        fields: u32,
        pattern: Option<String>,
        usual: &str,
        out: u32,
        size: u32,
        wide: bool,
    ) -> u32 {
        const LONG_DATE: u32 = 2;
        let fields = match fields {
            0 => super::kernel::fields_of(self.to_local_time(self.file_time())),
            _ => self.read_fields(fields),
        };
        let usual = if usual.starts_with('y') && flags & LONG_DATE != 0 { "yyyy'年'M'月'd'日'" } else { usual };
        let text = write_date(pattern.as_deref().unwrap_or(usual), fields);
        let length = self.put_text_or_length(out, size, &text, wide);
        if length < size { length + 1 } else { length }
    }

    /// Puts values into a text in the way of printf. Without `wide`, each letter is a byte. `values` is the address of
    /// the first value.
    pub(super) fn print(&self, pattern: &[u16], values: u32, wide: bool) -> Vec<u16> {
        let memory = &self.cpu.memory;
        let mut values = Values { memory, at: values };
        let mut result = Vec::new();
        let letters = pattern.iter().map(|&letter| char::from_u32(letter.into()).unwrap_or('\u{fffd}'));
        let mut rest = letters.enumerate().peekable();
        while let Some((at, letter)) = rest.next() {
            if letter != '%' {
                result.push(pattern[at]);
                continue
            }
            let (mut left, mut zeros, mut sign, mut other_form) = (false, false, "", false);
            while let Some((_, flag)) = rest.next_if(|(_, c)| "-+ #0".contains(*c)) {
                match flag {
                    '-' => left = true,
                    '0' => zeros = true,
                    '#' => other_form = true,
                    '+' => sign = "+",
                    _ => sign = if sign.is_empty() { " " } else { sign },
                }
            }
            let mut width = values.number(&mut rest);
            if width < 0 {
                left = true;
                width = width.saturating_neg();
            }
            let precision = match rest.next_if(|(_, c)| *c == '.') {
                Some(_) => usize::try_from(values.number(&mut rest)).ok(),
                None => None,
            };
            let mut size = String::new();
            while let Some((_, letter)) = rest.next_if(|(_, c)| "hlLwI".contains(*c)) {
                size.push(letter);
                if letter == 'I' {
                    while let Some((_, digit)) = rest.next_if(|(_, c)| "3264".contains(*c)) {
                        size.push(digit);
                    }
                }
            }
            let long = matches!(size.as_str(), "ll" | "I64" | "L");
            let integer = |values: &mut Values, signed: bool| {
                let low = values.next();
                match (size.as_str(), signed) {
                    _ if long => {
                        let value = u64::from(low) | u64::from(values.next()) << 32;
                        if signed { i128::from(value as i64) } else { value.into() }
                    },
                    ("h", true) => (low as i16).into(),
                    ("h", false) => (low as u16).into(),
                    (_, true) => (low as i32).into(),
                    (_, false) => low.into(),
                }
            };
            let Some((_, kind)) = rest.next() else { break };
            let units = |text: String| text.encode_utf16().collect::<Vec<u16>>();
            // What comes first and stays in front of the zeros that fill it up, and the rest
            let mut front = String::new();
            let body = match kind {
                'd' | 'i' | 'u' | 'o' | 'x' | 'X' | 'p' => {
                    let value = integer(&mut values, matches!(kind, 'd' | 'i'));
                    let digits = match kind {
                        'o' => format!("{:o}", value),
                        'x' => format!("{:x}", value),
                        'X' => format!("{:X}", value),
                        'p' => format!("{:08X}", value),
                        _ => value.unsigned_abs().to_string(),
                    };
                    if matches!(kind, 'd' | 'i') {
                        front += if value < 0 { "-" } else { sign };
                    } else if other_form && value != 0 {
                        front += match kind {
                            'x' => "0x",
                            'X' => "0X",
                            'o' => "0",
                            _ => "",
                        };
                    }
                    if precision.is_some() {
                        zeros = false;
                    }
                    let digits = if precision == Some(0) && value == 0 { String::new() } else { digits };
                    units(format!("{:0>width$}", digits, width = precision.unwrap_or(1)))
                },
                'e' | 'E' | 'f' | 'F' | 'g' | 'G' | 'a' | 'A' => {
                    let value = f64::from_bits(u64::from(values.next()) | u64::from(values.next()) << 32);
                    front += if value.is_sign_negative() { "-" } else { sign };
                    units(print_number(value.abs(), kind, precision.unwrap_or(6), other_form))
                },
                'c' | 'C' => {
                    let is_wide = match size.as_str() {
                        "h" => false,
                        "l" | "w" => true,
                        _ => (kind == 'c') == wide,
                    };
                    let value = values.next();
                    match (is_wide, wide) {
                        (true, false) => encode(0, &[value as u16], true).0.into_iter().map(u16::from).collect(),
                        (false, true) => decode(0, &[value as u8]),
                        _ => vec![if wide { value as u16 } else { value as u8 as u16 }],
                    }
                },
                's' | 'S' => {
                    let is_wide = match size.as_str() {
                        "h" => false,
                        "l" | "w" => true,
                        _ => (kind == 's') == wide,
                    };
                    let most = precision.unwrap_or(usize::MAX);
                    let mut text = match values.next() {
                        0 => units("(null)".into()),
                        at if is_wide => {
                            let length = (0..most.min(1 << 20) as u32).take_while(|&n| memory.u16(at + 2 * n) != 0);
                            let letters: Vec<u16> = length.map(|n| memory.u16(at + 2 * n)).collect();
                            let bytes = || encode(0, &letters, true).0.into_iter().map(u16::from).collect();
                            if wide { letters } else { bytes() }
                        },
                        at => {
                            let length = (0..most.min(1 << 20) as u32).take_while(|&n| memory.u8(at + n) != 0);
                            let bytes: Vec<u8> = length.map(|n| memory.u8(at + n)).collect();
                            if wide { decode(0, &bytes) } else { bytes.into_iter().map(u16::from).collect() }
                        },
                    };
                    text.truncate(most);
                    text
                },
                // (How much there is so far would go to an address. That's more often used for harm than for good.)
                'n' => {
                    values.next();
                    Vec::new()
                },
                _ => vec![pattern[at.max(1)].max(kind as u16)],
            };
            let missing = (width as usize).saturating_sub(front.len() + body.len());
            let mut fill = |letter: char| result.extend(std::iter::repeat(letter as u16).take(missing));
            if !left && !zeros {
                fill(' ');
            }
            result.extend(units(front));
            if !left && zeros {
                result.extend(std::iter::repeat('0' as u16).take(missing));
            }
            result.extend(body);
            if left {
                result.extend(std::iter::repeat(' ' as u16).take(missing));
            }
        }
        result
    }
}

/// The values for printf, one after the other on the stack
struct Values<'a> {
    memory: &'a Memory,
    at: u32,
}

impl Values<'_> {
    fn next(&mut self) -> u32 {
        self.at = self.at.wrapping_add(4);
        self.memory.u32(self.at.wrapping_sub(4))
    }

    /// A number in the pattern, or the next value if there's a * instead
    fn number(&mut self, rest: &mut std::iter::Peekable<impl Iterator<Item = (usize, char)>>) -> i32 {
        if rest.next_if(|&(_, c)| c == '*').is_some() {
            return self.next() as i32
        }
        let mut value = 0;
        while let Some((_, digit)) = rest.next_if(|(_, c)| c.is_ascii_digit()) {
            value = (value * 10 + digit as i32 - '0' as i32).min(100_000);
        }
        value
    }
}

/// A number that isn't negative, in the way of printf's %e, %f and %g
fn print_number(value: f64, kind: char, precision: usize, keep_zeros: bool) -> String {
    let upper = kind.is_ascii_uppercase();
    let exponential = |digits: usize| {
        let text = format!("{:.*e}", digits, value);
        let (digits, exponent) = text.split_once('e').unwrap_or((&text, "0"));
        let value: i32 = exponent.parse().unwrap_or(0);
        let (sign, exponent) = exponent.strip_prefix('-').map_or(('+', exponent), |rest| ('-', rest));
        // (Older ones of Microsoft's C libraries always write three digits here)
        (digits.to_string(), format!("e{}{:0>3}", sign, exponent), value)
    };
    let text = if value.is_nan() {
        "1.#QNAN".into()
    } else if value.is_infinite() {
        "1.#INF".into()
    } else {
        match kind.to_ascii_lowercase() {
            'f' => format!("{:.*}", precision, value),
            'e' => {
                let (digits, exponent, _) = exponential(precision);
                digits + &exponent
            },
            _ => {
                let precision = precision.max(1);
                let (digits, exponent, power): (_, _, i32) = exponential(precision - 1);
                let plain = |digits: String| match keep_zeros || !digits.contains('.') {
                    true => digits,
                    false => digits.trim_end_matches('0').trim_end_matches('.').to_string(),
                };
                if value != 0.0 && (power < -4 || power >= precision as i32) {
                    plain(digits) + &exponent
                } else {
                    plain(format!("{:.*}", (precision as i32 - 1 - power).max(0) as usize, value))
                }
            },
        }
    };
    if upper { text.to_uppercase() } else { text }
}

functions! { FUNCTIONS, stdcall, pc:
    GetACP() { JAPANESE }
    GetOEMCP() { JAPANESE }
    IsValidCodePage(number) { matches!(number, JAPANESE | UTF_8 | 437 | 850 | 1250..=1258 | 20127 | 28591) }
    GetCPInfo(number, out) { pc.write_page_information(number, out) }
    IsDBCSLeadByte(byte) { matches!(byte as u8, 0x81..=0x9f | 0xe0..=0xfc) }
    IsDBCSLeadByteEx(number, byte) { page(number) == JAPANESE && matches!(byte as u8, 0x81..=0x9f | 0xe0..=0xfc) }
    MultiByteToWideChar(number, _flags, text, length, out, size) {
        let letters = decode(number, &pc.sized_ansi(text, length));
        pc.put_wide(out, size, &letters)
    }
    WideCharToMultiByte(number, flags, text, length, out, size, _default, missing) {
        const NOTHING_SIMILAR: u32 = 0x400;
        let (bytes, lost) = encode(number, &pc.sized_wide(text, length), flags & NOTHING_SIMILAR == 0);
        if missing != 0 {
            pc.cpu.memory.set(missing, u32::from(lost));
        }
        pc.put_bytes(out, size, &bytes)
    }
    GetStringTypeW(kind, text, length, out) {
        for (n, letter) in (0..).zip(pc.sized_wide(text, length)) {
            pc.cpu.memory.set(out + 2 * n, if kind == 1 { letter_kind(letter) } else { 0 });
        }
        true
    }
    GetStringTypeExW(_locale, kind, text, length, out) {
        for (n, letter) in (0..).zip(pc.sized_wide(text, length)) {
            pc.cpu.memory.set(out + 2 * n, if kind == 1 { letter_kind(letter) } else { 0 });
        }
        true
    }
    GetStringTypeA(_locale, kind, text, length, out) {
        let bytes = pc.sized_ansi(text, length);
        for (n, letter) in (0..).zip(decode(0, &bytes)) {
            pc.cpu.memory.set(out + 2 * n, if kind == 1 { letter_kind(letter) } else { 0 });
        }
        true
    }
    LCMapStringW(_locale, flags, text, length, out, size) {
        const SORT_KEY: u32 = 0x400;
        let letters = pc.sized_wide(text, length);
        if flags & SORT_KEY != 0 {
            let key = pc.sort_key(flags, &letters);
            pc.put_bytes(out, size, &key)
        } else {
            let letters = pc.map_letters(flags, &letters);
            pc.put_wide(out, size, &letters)
        }
    }
    LCMapStringA(_locale, flags, text, length, out, size) {
        const SORT_KEY: u32 = 0x400;
        let letters = decode(0, &pc.sized_ansi(text, length));
        let bytes = if flags & SORT_KEY != 0 {
            pc.sort_key(flags, &letters)
        } else {
            encode(0, &pc.map_letters(flags, &letters), true).0
        };
        pc.put_bytes(out, size, &bytes)
    }
    CompareStringW(_locale, flags, a, a_length, b, b_length) {
        pc.compare(flags, &pc.sized_wide(a, a_length), &pc.sized_wide(b, b_length))
    }
    CompareStringA(_locale, flags, a, a_length, b, b_length) {
        pc.compare(flags, &decode(0, &pc.sized_ansi(a, a_length)), &decode(0, &pc.sized_ansi(b, b_length)))
    }
    GetLocaleInfoA(_locale, kind, out, size) { pc.locale_information(kind, out, size, false) }
    GetLocaleInfoW(_locale, kind, out, size) { pc.locale_information(kind, out, size, true) }
    GetUserDefaultLCID() { LANGUAGE }
    GetSystemDefaultLCID() { LANGUAGE }
    GetThreadLocale() { LANGUAGE }
    SetThreadLocale(_locale) { true }
    GetUserDefaultLangID() { LANGUAGE }
    GetSystemDefaultLangID() { LANGUAGE }
    GetUserDefaultUILanguage() { LANGUAGE }
    IsValidLocale(_locale, _flags) { true }
    EnumSystemLocalesA(_function, _flags) { true }
    EnumSystemLocalesW(_function, _flags) { true }
    GetDateFormatA(_locale, flags, fields, pattern, out, size) {
        let pattern = (pattern != 0).then(|| pc.ansi_text(pattern));
        pc.format_date(flags, fields, pattern, "yyyy/MM/dd", out, size, false)
    }
    GetDateFormatW(_locale, flags, fields, pattern, out, size) {
        let pattern = (pattern != 0).then(|| pc.wide_text(pattern));
        pc.format_date(flags, fields, pattern, "yyyy/MM/dd", out, size, true)
    }
    GetTimeFormatA(_locale, flags, fields, pattern, out, size) {
        let pattern = (pattern != 0).then(|| pc.ansi_text(pattern));
        pc.format_date(flags, fields, pattern, "H:mm:ss", out, size, false)
    }
    GetTimeFormatW(_locale, flags, fields, pattern, out, size) {
        let pattern = (pattern != 0).then(|| pc.wide_text(pattern));
        pc.format_date(flags, fields, pattern, "H:mm:ss", out, size, true)
    }
    lstrlenA(text) { if text == 0 { 0 } else { pc.cpu.memory.text(text).len() as u32 } }
    lstrlenW(text) { if text == 0 { 0 } else { pc.cpu.memory.wide(text).len() as u32 } }
    lstrcpyA(out, text) {
        let bytes = pc.cpu.memory.text(text).to_vec();
        pc.cpu.memory.write_text(out, &bytes);
        out
    }
    lstrcpyW(out, text) {
        let letters = pc.cpu.memory.wide(text);
        pc.cpu.memory.write_wide(out, &letters);
        out
    }
    lstrcpynA(out, text, size) {
        let bytes: Vec<u8> = pc.cpu.memory.text(text).iter().copied().take((size as usize).max(1) - 1).collect();
        pc.cpu.memory.write_text(out, &bytes);
        out
    }
    lstrcatA(out, text) {
        let bytes = pc.cpu.memory.text(text).to_vec();
        let end = out + pc.cpu.memory.text(out).len() as u32;
        pc.cpu.memory.write_text(end, &bytes);
        out
    }
    lstrcmpA(a, b) {
        let [a, b] = [a, b].map(|text| decode(0, pc.cpu.memory.text(text)));
        pc.compare(0, &a, &b).wrapping_sub(2)
    }
    lstrcmpW(a, b) { pc.compare(0, &pc.cpu.memory.wide(a), &pc.cpu.memory.wide(b)).wrapping_sub(2) }
    lstrcmpiA(a, b) {
        let [a, b] = [a, b].map(|text| decode(0, pc.cpu.memory.text(text)));
        pc.compare(1, &a, &b).wrapping_sub(2)
    }
    lstrcmpiW(a, b) { pc.compare(1, &pc.cpu.memory.wide(a), &pc.cpu.memory.wide(b)).wrapping_sub(2) }
}

functions! { USER_FUNCTIONS, stdcall, pc:
    CharUpperW(text) {
        if text <= 0xffff {
            change_case(text as u16, true).into()
        } else {
            let letters: Vec<u16> = pc.cpu.memory.wide(text).into_iter().map(|c| change_case(c, true)).collect();
            pc.cpu.memory.write_wide(text, &letters);
            text
        }
    }
    CharLowerW(text) {
        if text <= 0xffff {
            change_case(text as u16, false).into()
        } else {
            let letters: Vec<u16> = pc.cpu.memory.wide(text).into_iter().map(|c| change_case(c, false)).collect();
            pc.cpu.memory.write_wide(text, &letters);
            text
        }
    }
    CharNextA(text) {
        match pc.cpu.memory.u8(text) {
            0 => text,
            0x81..=0x9f | 0xe0..=0xfc if pc.cpu.memory.u8(text + 1) != 0 => text + 2,
            _ => text + 1,
        }
    }
    CharNextW(text) { if pc.cpu.memory.u16(text) == 0 { text } else { text + 2 } }
}

functions! { PRINT_FUNCTIONS, cdecl, pc:
    wsprintfA(out, pattern; values) {
        let pattern: Vec<u16> = pc.cpu.memory.text(pattern).iter().map(|&b| b.into()).collect();
        let text: Vec<u8> = pc.print(&pattern, values, false).into_iter().take(1023).map(|unit| unit as u8).collect();
        pc.cpu.memory.write_text(out, &text);
        text.len() as u32
    }
    wsprintfW(out, pattern; values) {
        let mut text = pc.print(&pc.cpu.memory.wide(pattern), values, true);
        text.truncate(1023);
        pc.cpu.memory.write_wide(out, &text);
        text.len() as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_pages() {
        let text = "アイワナ 表ソ！é";
        let letters: Vec<u16> = text.encode_utf16().collect();
        let (bytes, missing) = encode(0, &letters, true);
        assert_eq!(bytes, b"\x83A\x83C\x83\x8f\x83i \x95\\\x83\\\x81Ie");
        assert!(!missing);
        assert_eq!(String::from_utf16_lossy(&decode(0, &bytes)), "アイワナ 表ソ！e");
        // Every single byte that isn't the first of two comes back
        for byte in (0..=0x80).chain(0xa0..=0xdf).chain(0xfd..=0xff) {
            assert_eq!(encode(0, &decode(0, &[byte]), false), (vec![byte], false), "{:x}", byte);
        }
        assert_eq!(encode(0, &decode(0, b"\xf0\x40\xf9\xfc"), false).0, b"\xf0\x40\xf9\xfc");
        assert_eq!(encode(0, &[0xd83d, 0xde00], true), (b"??".to_vec(), true));
        assert_eq!(decode(65001, "é😀".as_bytes()), [0xe9, 0xd83d, 0xde00]);
    }

    #[test]
    fn cases() {
        assert_eq!([b'a'.into(), 0xe9, 0xf7, 0xff, 0x101, 0x3b1, 0x30a2].map(|c| change_case(c, true)), [
            b'A'.into(),
            0xc9,
            0xf7,
            0x178,
            0x100,
            0x391,
            0x30a2
        ]);
        assert_eq!([b'Z'.into(), 0xd7, 0x178, 0x410].map(|c| change_case(c, false)), [b'z'.into(), 0xd7, 0xff, 0x430]);
    }

    #[test]
    fn dates() {
        let fields = [2026, 12, 3, 23, 13, 5, 9, 0];
        assert_eq!(write_date("yyyy/MM/dd", fields), "2026/12/23");
        assert_eq!(write_date("yyyy'年'M'月'd'日' dddd", fields), "2026年12月23日 水曜日");
        assert_eq!(write_date("tt h:mm:ss", fields), "午後 1:05:09");
    }

    #[test]
    fn numbers() {
        assert_eq!(print_number(0.5, 'f', 6, false), "0.500000");
        assert_eq!(print_number(1234.5678, 'e', 3, false), "1.235e+003");
        assert_eq!(print_number(0.0001, 'g', 6, false), "0.0001");
        assert_eq!(print_number(0.00001, 'g', 6, false), "1e-005");
        assert_eq!(print_number(1e6, 'g', 6, false), "1e+006");
        assert_eq!(print_number(100000.0, 'g', 6, false), "100000");
        assert_eq!(print_number(0.0, 'g', 6, false), "0");
    }
}
