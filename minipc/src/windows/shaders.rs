//! Compiling shaders.
//!
//! GameMaker translates a game's shaders from GLSL ES to HLSL when the game is made, and hands the HLSL to Direct3D's
//! compiler when it's played. That compiler is a DLL that neither comes with the game nor with this player. But the
//! game's data has the GLSL ES that the HLSL was made from as well, so the front end gets that, together with where
//! the HLSL has its values. The program itself only sees that everything was compiled, and which values there are.

use super::{com::Kind, functions, Pc};
use crate::graphics::{usage, Original, Uniform};
use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
};

const OK: u32 = 0;
const INVALID_CALL: u32 = 0x8876_086c;

const VERTEX_SHADER_3: u32 = 0xfffe_0300;
const PIXEL_SHADER_3: u32 = 0xffff_0300;
const END: u32 = 0xffff;
/// Two words that are a comment in a shader's code. Its first word says whose it is.
const COMMENT: u32 = 0x0002_fffe;
const OURS: u32 = u32::from_le_bytes(*b"GM8P");

/// How long the description of a value is
const DESCRIPTION: u32 = 48;

#[derive(Default)]
pub(super) struct Shaders {
    /// The shaders that were found, by the number that's in their code
    originals: Vec<Rc<Original>>,
    /// Blocks of memory that are objects: where they are, and how long
    buffers: HashMap<u32, (u32, u32)>,
    /// Lists of values: where their descriptions are, and how many there are
    tables: HashMap<u32, (u32, u32)>,
}

/// A value that HLSL text has, and where the compiler puts it
#[derive(Debug, PartialEq)]
struct Value<'a> {
    kind: &'a str,
    name: &'a str,
    /// How many there are, if it's an array
    elements: Option<u32>,
    sampler: bool,
    register: u32,
}

fn is_word(letter: char) -> bool {
    letter.is_ascii_alphanumeric() || letter == '_'
}

/// All names, numbers and other signs of a text, without comments
fn words(text: &str) -> Vec<&str> {
    let mut words = Vec::new();
    let mut rest = text;
    loop {
        rest = rest.trim_start();
        let Some(first) = rest.chars().next() else { return words };
        let length = if rest.starts_with("//") {
            rest = rest.find('\n').map_or("", |end| &rest[end..]);
            continue
        } else if rest.starts_with("/*") {
            rest = rest.find("*/").map_or("", |end| &rest[end + 2..]);
            continue
        } else if is_word(first) {
            rest.find(|letter| !is_word(letter)).unwrap_or(rest.len())
        } else {
            first.len_utf8()
        };
        words.push(&rest[..length]);
        rest = &rest[length..];
    }
}

/// The values that a shader takes: "uniform float4 name[8] : register(c5);"
fn values<'a>(words: &[&'a str]) -> Vec<Value<'a>> {
    let mut values = Vec::new();
    for start in (0..words.len()).filter(|&n| words[n] == "uniform") {
        let Some(end) = words[start..].iter().position(|&word| word == ";") else { break };
        let declaration = &words[start + 1..start + end];
        let [kind, name, rest @ ..] = declaration else { continue };
        let elements = match rest {
            ["[", count, "]", ..] => count.parse().ok(),
            _ => None,
        };
        let register = rest.iter().position(|&word| word == "register");
        let Some(place) = register.and_then(|n| rest.get(n + 2)) else { continue };
        let sampler = place.starts_with(['s', 'S']);
        let Some(register) = place.get(1..).and_then(|number| number.parse().ok()) else { continue };
        values.push(Value { kind, name, elements, sampler, register });
    }
    values
}

/// Every name that's used from the function `main` on, which leaves out what the compiler would leave out
fn used<'a>(words: &[&'a str]) -> HashSet<&'a str> {
    // Where the functions are: a name, something in brackets, maybe what the result is for, and a block
    let mut functions = HashMap::new();
    let mut depth = 0;
    let mut n = 0;
    while n < words.len() {
        match words[n] {
            "{" => depth += 1,
            "}" => depth -= 1,
            "(" if depth == 0 && n > 0 => {
                let name = words[n - 1];
                let Some(end) = words[n..].iter().position(|word| matches!(*word, "{" | ";" | "=")) else { break };
                let start = n + end;
                if words[start] == "{" {
                    let mut inside = 0;
                    let length = words[start..].iter().position(|&word| {
                        inside += i32::from(word == "{") - i32::from(word == "}");
                        inside == 0
                    });
                    let end = length.map_or(words.len(), |length| start + length);
                    // (There can be several with the same name)
                    functions.entry(name).or_insert_with(Vec::new).extend_from_slice(&words[n..end]);
                    n = end;
                } else {
                    n = start;
                }
            },
            _ => (),
        }
        n += 1;
    }
    let mut used = HashSet::new();
    let mut left = vec!["main"];
    while let Some(name) = left.pop() {
        for &word in functions.get(name).map_or(&[][..], |body| body) {
            if used.insert(word) {
                left.push(word);
            }
        }
    }
    used
}

/// What the vertices have to have: "float4 _in_Colour : COLOR0;" in a structure with that name
fn inputs(words: &[&str]) -> Vec<(String, u8, u8)> {
    let Some(start) = words.windows(2).position(|pair| pair == ["struct", "VS_INPUT"]) else { return Vec::new() };
    let words = &words[start + 2..];
    let end = words.iter().position(|&word| word == "}").unwrap_or(words.len());
    let mut inputs = Vec::new();
    for line in words[..end].split(|&word| word == ";" || word == "{") {
        let [_, name, .., ":", place] = line else { continue };
        let number = place.trim_start_matches(|letter: char| !letter.is_ascii_digit());
        let usage = match &place[..place.len() - number.len()] {
            "POSITION" => usage::POSITION,
            "NORMAL" => usage::NORMAL,
            "COLOR" => usage::COLOR,
            "TEXCOORD" => usage::TEXTURE_COORDINATES,
            "BLENDWEIGHT" => usage::BLEND_WEIGHT,
            "BLENDINDICES" => usage::BLEND_INDICES,
            "TANGENT" => usage::TANGENT,
            "BINORMAL" => usage::BINORMAL,
            _ => continue,
        };
        inputs.push((original_name(name).into(), usage, number.parse().unwrap_or(0)));
    }
    inputs
}

/// The names in the HLSL are those of the GLSL with a line in front
fn original_name(name: &str) -> &str {
    name.strip_prefix('_').unwrap_or(name)
}

/// Rows and columns of a type like float4x4 or bool, and what it's made of
fn shape(kind: &str) -> (&str, u32, u32) {
    let sizes = kind.trim_start_matches(|letter: char| !letter.is_ascii_digit());
    let base = &kind[..kind.len() - sizes.len()];
    let mut sizes = sizes.split('x').map(|size| size.parse().unwrap_or(1));
    match (sizes.next(), sizes.next()) {
        (Some(rows), Some(columns)) => (base, rows, columns),
        (Some(columns), None) => (base, 1, columns),
        _ => (base, 1, 1),
    }
}

impl Value<'_> {
    /// How many registers it takes: matrices are stored by columns
    fn registers(&self) -> u32 {
        let (_, rows, columns) = shape(self.kind);
        let each = if self.sampler || rows == 1 { 1 } else { columns };
        each * self.elements.unwrap_or(1)
    }

    /// Its description as Direct3D gives it, without the address of the name
    fn describe(&self) -> [u32; 11] {
        const FLOATS: u32 = 2;
        const SAMPLER: u32 = 3;
        let (base, rows, columns) = shape(self.kind);
        let (set, class, kind) = match base {
            "samplerCUBE" => (SAMPLER, 4, 14),
            _ if self.sampler => (SAMPLER, 4, 12),
            _ => {
                let class = match (rows, columns) {
                    (1, 1) => 0,
                    (1, _) => 1,
                    _ => 3,
                };
                let kind = match base {
                    "bool" => 1,
                    "int" => 2,
                    _ => 3,
                };
                (FLOATS, class, kind)
            },
        };
        let (rows, columns) = if self.sampler { (1, 1) } else { (rows, columns) };
        let elements = self.elements.unwrap_or(1);
        [
            set,
            self.register,
            self.registers(),
            class,
            kind,
            rows,
            columns,
            elements,
            0,
            rows * columns * elements * 4,
            0,
        ]
    }
}

impl Pc {
    /// The GLSL ES text that HLSL text was made from. Both are in the same list in the game's data, which has to be
    /// in memory, not far before the text.
    fn original_text(&self, source: u32, text: &[u8]) -> Option<String> {
        const FAR: u32 = 0x800_0000;
        const RECORD: u32 = 32;
        let memory = &self.cpu.memory;
        let first = source.saturating_sub(FAR).max(0x1_0000);
        let before = memory.slice(first, (source - first) as usize);
        let is_data = |place: &&[u8]| place.starts_with(b"FORM") && place[8..].starts_with(b"GEN8");
        let place = before.windows(12).rev().position(|place| is_data(&place))?;
        let form = source - 12 - place as u32;

        // Its parts: a name, a size and the contents
        let end = form + 8 + memory.u32(form + 4);
        let mut at = form + 8;
        while memory.slice(at, 4) != b"SHDR" {
            at = at.checked_add(8 + memory.u32(at + 4)).filter(|&next| next > at && next < end)?;
        }
        let string = |at: u32| match memory.u32(at) {
            0 => &[][..],
            place => memory.text(form + place),
        };
        for n in 0..memory.u32(at + 8).min(10_000) {
            let record = form + memory.u32(at + 12 + 4 * n);
            // Name and kind, then the texts for vertices and pixels: GLSL ES, GLSL and HLSL
            if !memory.has(record, RECORD as usize) {
                return None
            }
            for which in [0, 1] {
                if string(record + 24 + 4 * which) == text {
                    return Some(String::from_utf8_lossy(string(record + 8 + 4 * which)).into_owned())
                }
            }
        }
        None
    }

    /// Compiles HLSL text. If that's not possible, it's `None`.
    pub(super) fn compile(&mut self, source: u32, length: u32, pixel: bool, out: u32, constants: u32) -> Option<u32> {
        let bytes = self.cpu.memory.slice(source, length as usize).to_vec();
        let text = self.original_text(source, &bytes)?;
        let hlsl = String::from_utf8_lossy(&bytes);
        let words = words(&hlsl);
        let used = used(&words);
        let mut values = values(&words);
        values.retain(|value| used.contains(value.name));
        let uniforms = values.iter().map(|value| Uniform {
            name: original_name(value.name).into(),
            elements: value.elements,
            sampler: value.sampler,
            register: value.register,
        });
        let original = Original { pixel, text, uniforms: uniforms.collect(), inputs: inputs(&words) };
        let number = self.shaders.originals.len() as u32;
        self.shaders.originals.push(Rc::new(original));

        let version = if pixel { PIXEL_SHADER_3 } else { VERTEX_SHADER_3 };
        let code = [version, COMMENT, OURS, number, END];
        let buffer = self.new_buffer(4 * code.len() as u32);
        let block = self.shaders.buffers[&buffer].0;
        for (n, word) in (0..).zip(code) {
            self.cpu.memory.set(block + 4 * n, word);
        }
        if out != 0 {
            self.cpu.memory.set(out, buffer);
        }
        if constants != 0 {
            let table = self.new_table(&values);
            self.cpu.memory.set(constants, table);
        }
        Some(OK)
    }

    /// The shader that code from `compile` stands for
    pub(super) fn original(&self, code: &[u32]) -> Option<Rc<Original>> {
        match code {
            [_, COMMENT, OURS, number, ..] => self.shaders.originals.get(*number as usize).cloned(),
            _ => None,
        }
    }

    pub(super) fn new_buffer(&mut self, size: u32) -> u32 {
        let block = self.allocate_zeroed(size);
        let buffer = self.new_object(Kind::Block, None);
        self.shaders.buffers.insert(buffer, (block, size));
        buffer
    }

    fn new_table(&mut self, values: &[Value]) -> u32 {
        let names: u32 = values.iter().map(|value| value.name.len() as u32 + 1).sum();
        let count = values.len() as u32;
        let block = self.allocate_zeroed(DESCRIPTION * count + names);
        let mut name = block + DESCRIPTION * count;
        for (n, value) in (0..).zip(values) {
            let at = block + DESCRIPTION * n;
            self.cpu.memory.set(at, name);
            for (field, number) in (1..).zip(value.describe()) {
                self.cpu.memory.set(at + 4 * field, number);
            }
            self.cpu.memory.write_text(name, value.name.as_bytes());
            name += value.name.len() as u32 + 1;
        }
        let table = self.new_object(Kind::Constants, None);
        self.shaders.tables.insert(table, (block, count));
        table
    }

    pub(super) fn drop_block(&mut self, address: u32) {
        let block = self.shaders.buffers.remove(&address).or_else(|| self.shaders.tables.remove(&address));
        if let Some((block, _)) = block {
            self.free(block);
        }
    }

    /// Finds the description of a value from what a program can have as a handle: the address of the description,
    /// or a name
    fn value(&self, table: u32, handle: u32) -> Option<u32> {
        let &(block, count) = self.shaders.tables.get(&table)?;
        let descriptions = block..block + DESCRIPTION * count;
        if descriptions.contains(&handle) {
            return Some(handle)
        }
        let memory = &self.cpu.memory;
        let name = (handle != 0).then(|| memory.text(handle))?;
        descriptions.step_by(DESCRIPTION as usize).find(|&at| memory.text(memory.u32(at)) == name)
    }
}

functions! { BLOCK, stdcall, pc:
    QueryInterface(this, id, out) { pc.query_interface(this, id, out) }
    AddRef(this) { pc.add_reference(this) }
    Release(this) { pc.release(this) }
    GetBufferPointer(this) { pc.shaders.buffers.get(&this).map_or(0, |buffer| buffer.0) }
    GetBufferSize(this) { pc.shaders.buffers.get(&this).map_or(0, |buffer| buffer.1) }
}

functions! { CONSTANTS, stdcall, pc:
    QueryInterface(this, id, out) { pc.query_interface(this, id, out) }
    AddRef(this) { pc.add_reference(this) }
    Release(this) { pc.release(this) }
    GetBufferPointer(this) { pc.shaders.tables.get(&this).map_or(0, |table| table.0) }
    GetBufferSize(this) { pc.shaders.tables.get(&this).map_or(0, |table| table.1 * DESCRIPTION) }
    GetDesc(this, out) {
        let count = pc.shaders.tables.get(&this).map_or(0, |table| table.1);
        for (n, value) in (0..).zip([0, VERTEX_SHADER_3, count]) {
            pc.cpu.memory.set(out + 4 * n, value);
        }
        OK
    }
    GetConstantDesc(this, handle, out, count) {
        let Some(value) = pc.value(this, handle) else { return INVALID_CALL.into() };
        if out != 0 {
            pc.cpu.memory.copy(value, out, DESCRIPTION as usize);
        }
        if count != 0 {
            pc.cpu.memory.set(count, 1u32);
        }
        OK
    }
    GetSamplerIndex(this, handle) {
        const SAMPLER: u32 = 3;
        let value = pc.value(this, handle).filter(|value| pc.cpu.memory.u32(value + 4) == SAMPLER);
        value.map_or(u32::MAX, |value| pc.cpu.memory.u32(value + 8))
    }
    GetConstant(this, parent, n) {
        let table = pc.shaders.tables.get(&this).filter(|table| parent == 0 && n < table.1);
        table.map_or(0, |table| table.0 + DESCRIPTION * n)
    }
    GetConstantByName(this, parent, name) {
        if parent == 0 { pc.value(this, name).unwrap_or(0) } else { 0 }
    }
    GetConstantElement(_this, _value, _n) { 0 }
    SetDefaults(_this, _device) { OK }
}


#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "
        uniform float4x4 _m[5] : register(c29); // uniform float _no : register(c1);
        uniform float _a : register(c2);
        uniform bool _b : register(c3);
        uniform sampler2D _s : register(s1);
        static float4 _c = float4(0, 0, 0, 0);
        void unused() { _a; }
        float2 one(in float x) { { return _b; } }
        float2 one(in float2 x) { return mul(_m[4], x); }
        struct VS_INPUT { float4 _in_Colour : COLOR0; float3 _in_Position : POSITION; float2 _u[2] : TEXCOORD3; };
        VS_OUTPUT main(VS_INPUT input) : X { one(1); tex2D(_s, 0); }
    ";

    #[test]
    fn text() {
        let words = words(TEXT);
        let values = values(&words);
        assert_eq!(values.iter().map(|value| value.name).collect::<Vec<_>>(), ["_m", "_a", "_b", "_s"]);
        assert_eq!(values[0].describe(), [2, 29, 20, 3, 3, 4, 4, 5, 0, 320, 0]);
        assert_eq!(values[2].describe(), [2, 3, 1, 0, 1, 1, 1, 1, 0, 4, 0]);
        assert_eq!(values[3].describe(), [3, 1, 1, 4, 12, 1, 1, 1, 0, 4, 0]);
        let used = used(&words);
        assert_eq!(["_m", "_a", "_b", "_s"].map(|name| used.contains(name)), [true, false, true, true]);
        let (color, position) = (("in_Colour", usage::COLOR, 0), ("in_Position", usage::POSITION, 0));
        let wanted = [color, position, ("u", usage::TEXTURE_COORDINATES, 3)];
        assert_eq!(inputs(&words), wanted.map(|(name, usage, n)| (name.to_string(), usage, n)));
    }
}
