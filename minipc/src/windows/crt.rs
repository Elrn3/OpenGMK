//! The C library that comes with Windows (msvcrt.dll). GameMaker's runtime has its own one built in, but Direct3D's
//! compiler for shaders uses this.

use super::{functions, text, Event, Pc, Reply};
use crate::cpu::{EBP, EBX, EDI, ESI, ESP, FS};

/// Names that can't be names of functions in here
pub(super) const OTHER_NAMES: &[(&str, &str)] =
    &[("??2@YAPAXI@Z", "operator_new"), ("??3@YAXPAX@Z", "operator_delete"), ("?terminate@@YAXXZ", "terminate")];

/// Not functions, but places with something in them, and how long they are. It's all zero.
pub(super) const DATA: &[(&str, u32)] =
    &[("_iob", 0x60), ("__pioinfo", 0x100), ("__badioinfo", 0x40), ("_adjust_fdiv", 4), ("__mb_cur_max", 4)];

const FAILED: u32 = u32::MAX;

fn letter(value: u32) -> char {
    char::from(value as u8)
}

/// How long a number is at the start of a text, if there's one
fn number_length(text: &str) -> usize {
    let digits = |text: &str| text.bytes().take_while(u8::is_ascii_digit).count();
    let sign = |text: &str| usize::from(text.starts_with(['+', '-']));
    let mut n = sign(text);
    let whole = digits(&text[n..]);
    n += whole;
    let mut fraction = 0;
    if text[n..].starts_with('.') {
        fraction = digits(&text[n + 1..]);
        if whole + fraction > 0 {
            n += 1 + fraction;
        }
    }
    if whole + fraction == 0 {
        return 0
    }
    if text[n..].starts_with(['e', 'E']) {
        let its_sign = sign(&text[n + 1..]);
        let exponent = digits(&text[n + 1 + its_sign..]);
        if exponent > 0 {
            n += 1 + its_sign + exponent;
        }
    }
    n
}

/// A number at the start of a text, and where the text goes on after it
fn number(text: &str) -> (f64, usize) {
    let rest = text.trim_start_matches([' ', '\t', '\n', '\r', '\x0b', '\x0c']);
    let spaces = text.len() - rest.len();
    match number_length(rest) {
        0 => (0.0, 0),
        length => (rest[..length].parse().unwrap_or(0.0), spaces + length),
    }
}

/// The same for whole numbers in any base
fn whole_number(text: &str, base: u32) -> (i64, usize) {
    let mut rest = text.trim_start_matches([' ', '\t', '\n', '\r', '\x0b', '\x0c']);
    let negative = rest.starts_with('-');
    rest = rest.strip_prefix(['+', '-']).unwrap_or(rest);
    let mut base = base;
    if matches!(base, 0 | 16) && (rest.starts_with("0x") || rest.starts_with("0X")) {
        (rest, base) = (&rest[2..], 16);
    } else if base == 0 {
        base = if rest.starts_with('0') { 8 } else { 10 };
    }
    let mut value = 0i64;
    let mut length = 0;
    while let Some(digit) = rest[length..].chars().next().and_then(|letter| letter.to_digit(base)) {
        value = value.saturating_mul(base.into()).saturating_add(digit.into());
        length += 1;
    }
    let end = text.len() - rest.len() + length;
    (if negative { -value } else { value }, if length == 0 { 0 } else { end })
}

impl Pc {
    /// Text as the bytes that it's made of. That's enough for a compiler.
    fn bytes_text(&self, at: u32) -> String {
        self.cpu.memory.text(at).iter().map(|&byte| char::from(byte)).collect()
    }

    fn put_c_text(&mut self, text: &str) -> u32 {
        let bytes: Vec<u8> = text.bytes().collect();
        let block = self.allocate(bytes.len() as u32 + 1);
        self.cpu.memory.write_text(block, &bytes);
        block
    }

    /// A text that stays the same and in the same place
    fn fixed_text(&mut self, text: &'static str) -> u32 {
        if let Some(&address) = self.kernel.names.get(text) {
            return address
        }
        let address = self.put_c_text(text);
        self.kernel.names.insert(text, address);
        address
    }

    /// snprintf: it returns -1 if there's not enough room
    fn print_to(&mut self, out: u32, size: u32, pattern: u32, values: u32, wide: bool) -> u32 {
        let pattern: Vec<u16> = if wide {
            self.cpu.memory.wide(pattern)
        } else {
            self.cpu.memory.text(pattern).iter().map(|&byte| byte.into()).collect()
        };
        let text = self.print(&pattern, values, wide);
        let unit = if wide { 2 } else { 1 };
        // (The zero at the end is left out if there's no room for it)
        for (n, letter) in (0..size).zip(text.iter().copied().chain([0])) {
            if wide {
                self.cpu.memory.set(out + unit * n, letter);
            } else {
                self.cpu.memory.set(out + unit * n, letter as u8);
            }
        }
        if text.len() as u32 > size { FAILED } else { text.len() as u32 }
    }

    /// A number with two halves, as arguments of functions are
    fn double(&self, at: u32) -> f64 {
        f64::from_bits(self.cpu.memory.u64(at))
    }

    /// Takes one or two numbers off the processor's own stack, and puts the result there
    fn with_top(&mut self, calculate: fn(f64) -> f64) {
        let fpu = &mut self.cpu.now.fpu;
        let value = fpu.top_f64();
        fpu.drop_top();
        fpu.push_f64(calculate(value));
    }

    fn with_two(&mut self, calculate: fn(f64, f64) -> f64) {
        let fpu = &mut self.cpu.now.fpu;
        let second = fpu.top_f64();
        fpu.drop_top();
        let first = fpu.top_f64();
        fpu.drop_top();
        fpu.push_f64(calculate(first, second));
    }

    /// Puts the elements from `n` on in their places among those before, which are in order already
    fn sort(&mut self, base: u32, count: u32, size: u32, compare: u32, n: u32) -> Reply {
        if n >= count { Reply::Value(0) } else { self.sort_one(base, count, size, compare, n, (0, n)) }
    }

    /// Looks for the place of element `n`, which is somewhere in this range
    fn sort_one(&mut self, base: u32, count: u32, size: u32, compare: u32, n: u32, place: (u32, u32)) -> Reply {
        let (low, high) = place;
        if low < high {
            let middle = (low + high) / 2;
            let arguments = vec![base + n * size, base + middle * size];
            return Reply::Call(
                compare,
                arguments,
                Box::new(move |pc, result| {
                    let place = if (result as i32) < 0 { (low, middle) } else { (middle + 1, high) };
                    pc.sort_one(base, count, size, compare, n, place)
                }),
            )
        }
        let (size_, from) = (size as usize, base + n * size);
        let element = self.cpu.memory.slice(from, size_).to_vec();
        self.cpu.memory.copy(base + low * size, base + (low + 1) * size, (n - low) as usize * size_);
        self.cpu.memory.write(base + low * size, &element);
        self.sort(base, count, size, compare, n + 1)
    }

    /// Reads values out of a text, and gives how many there were
    fn scan(&mut self, text: &str, pattern: &str, values: u32) -> u32 {
        let mut at = 0;
        let mut found = 0;
        let mut next = values;
        let mut pattern = pattern.chars().peekable();
        while let Some(letter) = pattern.next() {
            let rest = &text[at..];
            let spaces = rest.len() - rest.trim_start().len();
            if letter.is_ascii_whitespace() {
                at += spaces;
                continue
            }
            if letter != '%' {
                if !rest.starts_with(letter) {
                    break
                }
                at += letter.len_utf8();
                continue
            }
            let skip = pattern.next_if_eq(&'*').is_some();
            let mut width = 0;
            while let Some(digit) = pattern.peek().and_then(|letter| letter.to_digit(10)) {
                width = width * 10 + digit as usize;
                pattern.next();
            }
            let mut long = false;
            while let Some(size) = pattern.next_if(|letter| matches!(letter, 'l' | 'h' | 'L')) {
                long |= size != 'h';
            }
            let most = |start: usize| if width == 0 { text.len() } else { (start + width).min(text.len()) };
            let out = self.cpu.memory.u32(next);
            let kind = pattern.next().unwrap_or('%');
            let length = match kind {
                'd' | 'i' | 'u' | 'x' | 'X' => {
                    let base = match kind {
                        'x' | 'X' => 16,
                        'i' => 0,
                        _ => 10,
                    };
                    let start = at + spaces;
                    let (value, length) = whole_number(&text[start..most(start)], base);
                    if length > 0 && !skip {
                        self.cpu.memory.set(out, value as u32);
                    }
                    if length == 0 { 0 } else { spaces + length }
                },
                'e' | 'f' | 'g' => {
                    let start = at + spaces;
                    let (value, length) = number(&text[start..most(start)]);
                    if length > 0 && !skip {
                        if long {
                            self.cpu.memory.set(out, value.to_bits());
                        } else {
                            self.cpu.memory.set(out, (value as f32).to_bits());
                        }
                    }
                    if length == 0 { 0 } else { spaces + length }
                },
                's' => {
                    let start = at + spaces;
                    let word = &text[start..most(start)];
                    let word = word.split(|letter: char| letter.is_ascii_whitespace()).next().unwrap_or("");
                    if !word.is_empty() && !skip {
                        self.cpu.memory.write_text(out, word.as_bytes());
                    }
                    if word.is_empty() { 0 } else { spaces + word.len() }
                },
                'c' => {
                    let letters = &text[at..(at + width.max(1)).min(text.len())];
                    if !skip {
                        self.cpu.memory.write(out, letters.as_bytes());
                    }
                    letters.len()
                },
                'n' => {
                    self.cpu.memory.set(out, at as u32);
                    next += 4;
                    continue
                },
                _ => break,
            };
            if length == 0 {
                break
            }
            at += length;
            if !skip {
                next += 4;
                found += 1;
            }
        }
        found
    }

    /// What _setjmp3 keeps in its buffer, in the order of the C library
    fn keep_place(&mut self, buffer: u32) {
        let regs = self.cpu.now.regs;
        let back = self.cpu.memory.u32(regs[ESP]);
        let handlers = self.cpu.memory.u32(regs[FS]);
        let place = [regs[EBP], regs[EBX], regs[EDI], regs[ESI], regs[ESP] + 4, back, handlers];
        for (n, value) in (0..).zip(place) {
            self.cpu.memory.set(buffer + 4 * n, value);
        }
    }

    fn return_to_place(&mut self, buffer: u32, value: u32) -> Reply {
        let memory = &mut self.cpu.memory;
        let [ebp, ebx, edi, esi, esp, back, handlers] = [0, 1, 2, 3, 4, 5, 6].map(|n| memory.u32(buffer + 4 * n));
        memory.set(self.cpu.now.regs[FS], handlers);
        let regs = &mut self.cpu.now.regs;
        (regs[EBP], regs[EBX], regs[EDI], regs[ESI], regs[ESP]) = (ebp, ebx, edi, esi, esp);
        regs[crate::cpu::EAX] = value.max(1);
        self.cpu.now.eip = back;
        Reply::Resume
    }

    fn random(&mut self) -> u32 {
        self.kernel.random = self.kernel.random.wrapping_mul(214_013).wrapping_add(2_531_011);
        self.kernel.random >> 16 & 0x7fff
    }
}

functions! { FUNCTIONS, cdecl, pc:
    malloc(size) { pc.allocate(size) }
    calloc(count, size) { pc.allocate_zeroed(count.saturating_mul(size)) }
    realloc(block, size) { if block == 0 { pc.allocate(size) } else { pc.reallocate(block, size, false, false) } }
    free(block) {
        pc.free(block);
    }
    operator_new(size) { pc.allocate(size) }
    operator_delete(block) {
        pc.free(block);
    }

    memcpy(to, from, size) {
        pc.cpu.memory.copy(from, to, size as usize);
        to
    }
    memmove(to, from, size) {
        pc.cpu.memory.copy(from, to, size as usize);
        to
    }
    memset(to, value, size) {
        pc.cpu.memory.fill(to, size as usize, value as u8);
        to
    }
    _strdup(text) {
        let text = pc.cpu.memory.text(text).to_vec();
        let copy = pc.allocate(text.len() as u32 + 1);
        pc.cpu.memory.write_text(copy, &text);
        copy
    }
    _stricmp(a, b) {
        let [a, b] = [a, b].map(|at| pc.cpu.memory.text(at).to_ascii_lowercase());
        a.cmp(&b) as i32
    }
    wcstombs(out, text, size) {
        let bytes = text::encode(0, &pc.cpu.memory.wide(text), true).0;
        if out != 0 {
            for (n, byte) in (0..size).zip(bytes.iter().copied().chain([0])) {
                pc.cpu.memory.set(out + n, byte);
            }
        }
        (bytes.len() as u32).min(if out == 0 { u32::MAX } else { size })
    }
    wctomb(out, letter) {
        let bytes = text::encode(0, &[letter as u16], true).0;
        if out != 0 {
            pc.cpu.memory.write(out, &bytes);
            bytes.len() as u32
        } else {
            0
        }
    }

    isalnum(value) { letter(value).is_ascii_alphanumeric() && value < 256 }
    isalpha(value) { letter(value).is_ascii_alphabetic() && value < 256 }
    isdigit(value) { letter(value).is_ascii_digit() && value < 256 }
    isxdigit(value) { letter(value).is_ascii_hexdigit() && value < 256 }
    isspace(value) { matches!(value, 9..=13 | 32) }
    isleadbyte(_value) { false }
    iswalpha(value) { char::from_u32(value & 0xffff).map_or(false, char::is_alphabetic) }
    iswdigit(value) { char::from_u32(value & 0xffff).map_or(false, |letter| letter.is_ascii_digit()) }
    iswpunct(value) { char::from_u32(value & 0xffff).map_or(false, |letter| letter.is_ascii_punctuation()) }
    iswspace(value) { char::from_u32(value & 0xffff).map_or(false, char::is_whitespace) }
    setlocale(_which, _name) { pc.fixed_text("C") }

    atoi(text) { whole_number(&pc.bytes_text(text), 10).0 as i32 }
    atol(text) { whole_number(&pc.bytes_text(text), 10).0 as i32 }
    atof(text) { Reply::Number(number(&pc.bytes_text(text)).0) }
    strtod(text, end) {
        let (value, length) = number(&pc.bytes_text(text));
        if end != 0 {
            pc.cpu.memory.set(end, text + length as u32);
        }
        Reply::Number(value)
    }
    strtol(text, end, base) {
        let (value, length) = whole_number(&pc.bytes_text(text), base);
        if end != 0 {
            pc.cpu.memory.set(end, text + length as u32);
        }
        value.clamp(i32::MIN.into(), i32::MAX.into()) as i32
    }
    strtoul(text, end, base) {
        let (value, length) = whole_number(&pc.bytes_text(text), base);
        if end != 0 {
            pc.cpu.memory.set(end, text + length as u32);
        }
        value.min(u32::MAX.into()) as u32
    }
    _itoa(value, out, base) {
        let text = in_base((value as i32).unsigned_abs(), base);
        let text = if (value as i32) < 0 && base == 10 { format!("-{}", text) } else { in_base(value, base) };
        pc.cpu.memory.write_text(out, text.as_bytes());
        out
    }
    _ultoa(value, out, base) {
        pc.cpu.memory.write_text(out, in_base(value, base).as_bytes());
        out
    }
    _snprintf(out, size, pattern; values) { pc.print_to(out, size, pattern, values, false) }
    _vsnprintf(out, size, pattern, values) { pc.print_to(out, size, pattern, values, false) }
    _vsnwprintf(out, size, pattern, values) { pc.print_to(out, size, pattern, values, true) }
    sscanf(text, pattern; values) {
        let (text, pattern) = (pc.bytes_text(text), pc.bytes_text(pattern));
        pc.scan(&text, &pattern, values)
    }

    ceil(low, high) { Reply::Number(f64::from_bits(u64::from(high) << 32 | u64::from(low)).ceil()) }
    floor(low, high) { Reply::Number(f64::from_bits(u64::from(high) << 32 | u64::from(low)).floor()) }
    ldexp(low, high, exponent) {
        let value = f64::from_bits(u64::from(high) << 32 | u64::from(low));
        let mut left = (exponent as i32).clamp(-2200, 2200);
        let mut value = value;
        while left != 0 {
            // (In steps that don't go out of the range themselves)
            let step = left.clamp(-1000, 1000);
            value *= f64::from_bits(((1023 + step) as u64) << 52);
            left -= step;
        }
        Reply::Number(value)
    }
    frexp(low, high, out) {
        let value = f64::from_bits(u64::from(high) << 32 | u64::from(low));
        let (fraction, exponent) = split_number(value);
        pc.cpu.memory.set(out, exponent);
        Reply::Number(fraction)
    }
    modf(_low, _high, out; end) {
        let value = pc.double(end - 12);
        let whole = value.trunc();
        pc.cpu.memory.set(out, whole.to_bits());
        Reply::Number(if value.is_infinite() { 0.0 } else { value - whole })
    }
    _finite(low, high) { f64::from_bits(u64::from(high) << 32 | u64::from(low)).is_finite() }
    _isnan(low, high) { f64::from_bits(u64::from(high) << 32 | u64::from(low)).is_nan() }
    _CIacos() { pc.with_top(f64::acos) }
    _CIasin() { pc.with_top(f64::asin) }
    _CIatan() { pc.with_top(f64::atan) }
    _CIatan2() { pc.with_two(f64::atan2) }
    _CIcos() { pc.with_top(f64::cos) }
    _CIexp() { pc.with_top(f64::exp) }
    _CIfmod() { pc.with_two(|a, b| a % b) }
    _CIlog() { pc.with_top(f64::ln) }
    _CIpow() { pc.with_two(f64::powf) }
    _CIsin() { pc.with_top(f64::sin) }
    _CIsqrt() { pc.with_top(f64::sqrt) }
    _controlfp(value, mask) {
        // The C library has other numbers for these than the processor
        const PRECISION: u32 = 0x3_0000;
        let fpu = &mut pc.cpu.now.fpu;
        let now = u32::from(fpu.control());
        let precision = |bits: u32| match bits & PRECISION {
            0 => 0x300,
            0x1_0000 => 0x200,
            _ => 0,
        };
        if mask & PRECISION != 0 {
            fpu.set_control((now & !0x300 | precision(value)) as u16);
        }
        let now = u32::from(pc.cpu.now.fpu.control());
        let result = match now & 0x300 {
            0x300 => 0,
            0x200 => 0x1_0000,
            _ => 0x2_0000,
        };
        // Nothing is reported, and everything is rounded to the nearest
        result | 0x0008_001f
    }
    _clearfp() { 0 }

    rand() { pc.random() }
    srand(value) { pc.kernel.random = value }
    qsort(base, count, size, compare) { pc.sort(base, count, size, compare, 1) }
    _setjmp3(buffer, _count) {
        pc.keep_place(buffer);
        0
    }
    longjmp(buffer, value) { pc.return_to_place(buffer, value) }

    _initterm(first, end) {
        let functions = (first..end).step_by(4).map(|at| pc.cpu.memory.u32(at)).filter(|&function| function != 0);
        let calls: Vec<_> = functions.map(|function| (function, vec![])).collect();
        pc.call_all(calls.into_iter(), 0)
    }
    // (What a DLL wants to do at the end of the program isn't done)
    _onexit(function) { function }
    __dllonexit(function, _start, _end) { function }
    _lock(_n) {}
    _unlock(_n) {}
    _errno() {
        let block = pc.kernel.errno;
        if block == 0 {
            pc.kernel.errno = pc.allocate_zeroed(4);
        }
        pc.kernel.errno
    }
    __CxxFrameHandler(_record, _frame, _context, _dispatcher) { 1 }
    _except_handler3(_record, _frame, _context, _dispatcher) { 1 }
    _XcptFilter(_code, _pointers) { 0 }
    _amsg_exit(code) { Reply::End(Event::Stopped(format!("the C library stopped with error {}", code))) }
    _purecall() { Reply::End(Event::Stopped("the program called a function that isn't there".into())) }
    abort() { Reply::End(Event::Stopped("the program gave up".into())) }
    terminate() { Reply::End(Event::Stopped("the program gave up".into())) }
    exit(code) { Reply::End(Event::Ended(code)) }

    // There are no files for it
    _write(_file, _data, size) { size }
    _isatty(_file) { false }
    _fileno(_file) { 0 }
    _lseeki64(_file, _low, _high, _from) { Reply::Long(u64::MAX) }
    fflush(_file) { 0 }
    fread(_out, _size, _count, _file) { 0 }
    fwrite(_data, _size, count, _file) { count }
    _tempnam(_folder, _start) { 0 }
    _strdate(out) {
        let time = pc.to_local_time(pc.file_time());
        let [year, month, _, day, ..] = super::kernel::fields_of(time);
        let text = format!("{:02}/{:02}/{:02}", month, day, year % 100);
        pc.cpu.memory.write_text(out, text.as_bytes());
        out
    }
    _strtime(out) {
        let time = pc.to_local_time(pc.file_time());
        let [_, _, _, _, hour, minute, second, _] = super::kernel::fields_of(time);
        let text = format!("{:02}:{:02}:{:02}", hour, minute, second);
        pc.cpu.memory.write_text(out, text.as_bytes());
        out
    }
}

fn in_base(mut value: u32, base: u32) -> String {
    let base = base.clamp(2, 36);
    let mut digits = Vec::new();
    loop {
        digits.push(char::from_digit(value % base, base).unwrap_or('0'));
        value /= base;
        if value == 0 {
            break
        }
    }
    digits.iter().rev().collect()
}

/// A number as one from 0.5 to 1 and a power of two
fn split_number(value: f64) -> (f64, i32) {
    if value == 0.0 || !value.is_finite() {
        return (value, 0)
    }
    let mut bits = value.to_bits();
    let mut exponent = 0;
    if bits >> 52 & 0x7ff == 0 {
        bits = (value * f64::from_bits((1023 + 64) << 52)).to_bits();
        exponent = -64;
    }
    exponent += (bits >> 52 & 0x7ff) as i32 - 1022;
    (f64::from_bits(bits & !(0x7ff << 52) | 1022 << 52), exponent)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers() {
        assert_eq!(number("  -1.5e2x"), (-150.0, 8));
        assert_eq!(number("3.f"), (3.0, 2));
        assert_eq!(number(".5e"), (0.5, 2));
        assert_eq!(number("e5"), (0.0, 0));
        assert_eq!(number("-.x"), (0.0, 0));
        assert_eq!(whole_number(" 0x1Fg", 0), (31, 5));
        assert_eq!(whole_number("-12", 10), (-12, 3));
        assert_eq!(whole_number("x", 10), (0, 0));
        assert_eq!(in_base(255, 16), "ff");
        assert_eq!(in_base(0, 10), "0");
    }

    #[test]
    fn powers() {
        assert_eq!(split_number(8.0), (0.5, 4));
        assert_eq!(split_number(-0.75), (-0.75, 0));
        assert_eq!(split_number(0.0), (0.0, 0));
        let tiny = f64::from_bits(1);
        assert_eq!(split_number(tiny), (0.5, -1073));
    }
}
