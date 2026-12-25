//! IWannaOpen: the text of an RTF file, for the game information and show_text. Follows Microsoft's description of the
//! format. Only the text is kept: fonts, colours and pictures aren't.

use encoding_rs::Encoding;
use std::collections::HashMap;

/// What holds inside of a pair of braces
#[derive(Clone)]
struct Group {
    /// Whether this isn't text to show
    hidden: bool,
    /// Whether this is the list of fonts
    fonts: bool,
    font: i32,
    /// How many characters stand in for one written as a number
    stand_ins: usize,
}

struct Reader {
    text: String,
    /// Text that's still in a code page
    bytes: Vec<u8>,
    group: Group,
    /// Which code page a font's text is in
    encodings: HashMap<i32, &'static Encoding>,
    default: &'static Encoding,
    /// Stand-ins still to leave out
    leave_out: usize,
}

impl Reader {
    fn flush(&mut self) {
        let encoding = self.encodings.get(&self.group.font).copied().unwrap_or(self.default);
        self.text.push_str(&encoding.decode_without_bom_handling(&self.bytes).0);
        self.bytes.clear();
    }

    fn byte(&mut self, byte: u8) {
        if self.leave_out > 0 {
            self.leave_out -= 1;
        } else if !self.group.hidden {
            self.bytes.push(byte);
        }
    }

    fn put(&mut self, c: char) {
        if !self.group.hidden {
            self.flush();
            self.text.push(c);
        }
    }

    fn word(&mut self, word: &[u8], number: Option<i32>) {
        match word {
            b"par" | b"line" | b"sect" | b"page" | b"row" => self.put('\n'),
            b"tab" | b"cell" => self.put('\t'),
            b"emdash" => self.put('—'),
            b"endash" => self.put('–'),
            b"bullet" => self.put('•'),
            b"lquote" => self.put('‘'),
            b"rquote" => self.put('’'),
            b"ldblquote" => self.put('“'),
            b"rdblquote" => self.put('”'),
            b"fonttbl" => (self.group.fonts, self.group.hidden) = (true, true),
            b"colortbl" | b"stylesheet" | b"info" | b"pict" | b"object" | b"header" | b"footer" => {
                self.group.hidden = true
            },
            b"ansicpg" => self.default = code_page(number.unwrap_or(1252)).unwrap_or(self.default),
            b"fcharset" if self.group.fonts => {
                if let Some(encoding) = number.and_then(charset_code_page).and_then(code_page) {
                    self.encodings.insert(self.group.font, encoding);
                }
            },
            b"f" => {
                self.flush();
                self.group.font = number.unwrap_or(0);
            },
            b"uc" => self.group.stand_ins = number.unwrap_or(1).max(0) as usize,
            b"u" => {
                // Numbers over 32767 are written as negative ones
                let unit = number.unwrap_or(0) as u16;
                if let Some(c) = char::from_u32(unit.into()) {
                    self.put(c);
                }
                self.leave_out = self.group.stand_ins;
            },
            _ => (),
        }
    }
}

fn charset_code_page(charset: i32) -> Option<i32> {
    Some(match charset {
        0 => 1252,
        128 => 932,
        129 => 949,
        134 => 936,
        136 => 950,
        161 => 1253,
        162 => 1254,
        163 => 1258,
        177 => 1255,
        178 => 1256,
        186 => 1257,
        204 => 1251,
        222 => 874,
        238 => 1250,
        _ => return None,
    })
}

fn code_page(number: i32) -> Option<&'static Encoding> {
    let label = match number {
        932 => "shift_jis".into(),
        936 => "gbk".into(),
        949 => "euc-kr".into(),
        950 => "big5".into(),
        65001 => "utf-8".into(),
        number => format!("windows-{}", number),
    };
    Encoding::for_label(label.as_bytes())
}

/// The text in the file, which is in `encoding` if it doesn't say
pub fn text(file: &[u8], encoding: &'static Encoding) -> String {
    if !file.starts_with(b"{\\rtf") {
        return encoding.decode(file).0.replace("\r\n", "\n")
    }
    let mut reader = Reader {
        text: String::new(),
        bytes: Vec::new(),
        group: Group { hidden: false, fonts: false, font: -1, stand_ins: 1 },
        encodings: HashMap::new(),
        default: encoding,
        leave_out: 0,
    };
    let mut outer = Vec::new();
    let mut rest = file;
    while let [byte, after @ ..] = rest {
        rest = after;
        match byte {
            b'{' => {
                reader.flush();
                outer.push(reader.group.clone());
            },
            b'}' => {
                reader.flush();
                match outer.pop() {
                    Some(group) => reader.group = group,
                    None => break,
                }
            },
            b'\r' | b'\n' => (),
            b'\\' => match rest {
                [b'\'', a, b, after @ ..] => {
                    rest = after;
                    let digits = [*a, *b];
                    let digits = std::str::from_utf8(&digits).unwrap_or("");
                    if let Ok(byte) = u8::from_str_radix(digits, 16) {
                        reader.byte(byte);
                    }
                },
                [first, ..] if first.is_ascii_alphabetic() => {
                    let length = rest.iter().take_while(|c| c.is_ascii_alphabetic()).count();
                    let (word, after) = rest.split_at(length);
                    let sign = usize::from(after.first() == Some(&b'-'));
                    let digits = after[sign..].iter().take_while(|c| c.is_ascii_digit()).count();
                    let (number, after) = after.split_at(if digits > 0 { sign + digits } else { 0 });
                    let number = std::str::from_utf8(number).ok().and_then(|number| number.parse().ok());
                    // A space only ends the word
                    rest = after.strip_prefix(b" ").unwrap_or(after);
                    if word == b"bin" {
                        rest = rest.get(number.unwrap_or(0).max(0) as usize..).unwrap_or(&[]);
                    } else {
                        reader.word(word, number);
                    }
                },
                [symbol, after @ ..] => {
                    rest = after;
                    match symbol {
                        b'*' => reader.group.hidden = true,
                        b'~' => reader.put(' '),
                        b'_' => reader.put('-'),
                        b'\r' | b'\n' => reader.put('\n'),
                        b'\\' | b'{' | b'}' => reader.byte(*symbol),
                        _ => (),
                    }
                },
                [] => (),
            },
            byte => reader.byte(*byte),
        }
    }
    reader.flush();
    reader.text.trim_end().into()
}

#[cfg(test)]
mod tests {
    #[test]
    fn rtf_text() {
        let text = |file: &[u8]| super::text(file, encoding_rs::WINDOWS_1252);
        let start = r"{\rtf1\ansi\ansicpg1252\deff0{\fonttbl{\f0\fnil Arial;}{\f1\fnil\fcharset128 MS PGothic;}}".to_owned();
        let file = start.clone() + "{\\colortbl ;\\red0;}\r\n{\\*\\generator Msftedit;}\\viewkind4\\uc1\\pard\\f0 Arrows - move\\par\r\nZ \\'e9\\{\\par\r\n}";
        assert_eq!(text(file.as_bytes()), "Arrows - move\nZ é{");
        // A font for Japanese, characters as numbers with a stand-in after them, and the first font again
        let file = start + "\\f1\\fs24\\'82\\'a0\\u12356?\\u-247  x{\\b y}\\f0\\'82\\par}";
        assert_eq!(text(file.as_bytes()), "あい）xy‚");
        assert_eq!(text(b"plain\r\ntext"), "plain\ntext");
    }
}
