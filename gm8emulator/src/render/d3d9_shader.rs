//! IWannaOpen: translates compiled Direct3D 9 shaders to GLSL 3.30 (which also compiles as GLSL ES 3.00).
//!
//! Games made with GameMaker 8.2's DirectX extensions carry their shaders as Direct3D bytecode: the "shader code"
//! format of Microsoft's Direct3D 9 driver documentation, with the names of the shader's variables in a comment (the
//! constant table, CTAB). Each instruction becomes a line of GLSL working on variables named like the registers. The
//! functions it calls and the registers a game sets are in glsl/direct3d.glsl.
//!
//! How the two halves of a program fit together (what a missing half gives and takes, where the alpha test and fog
//! go, what an unwritten register reads as) follows gm8runner's dx9_shader_transpiler.cpp:
//! Copyright (c) 2026 gm8runner contributors, MIT licence (see IWannaOpen's docs/licences.md).

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Vertex,
    Pixel,
}

/// What a value passed between buffers and shaders, or between the two shaders, is for: D3DDECLUSAGE and an index
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Semantic {
    pub usage: u8,
    pub index: u8,
}

impl Semantic {
    pub const POSITION: Self = Self { usage: 0, index: 0 };
    pub const NORMAL: Self = Self { usage: 3, index: 0 };
    pub const POINT_SIZE: Self = Self { usage: 4, index: 0 };
    pub const TEXCOORD: Self = Self { usage: 5, index: 0 };
    pub const COLOUR: Self = Self { usage: 10, index: 0 };
    pub const FOG: Self = Self { usage: 11, index: 0 };

    /// A name for it in GLSL
    fn name(self) -> String {
        const NAMES: [&str; 14] = [
            "POSITION",
            "BLENDWEIGHT",
            "BLENDINDICES",
            "NORMAL",
            "PSIZE",
            "TEXCOORD",
            "TANGENT",
            "BINORMAL",
            "TESSFACTOR",
            "POSITIONT",
            "COLOR",
            "FOG",
            "DEPTH",
            "SAMPLE",
        ];
        format!("{}{}", NAMES.get(usize::from(self.usage)).unwrap_or(&"UNKNOWN"), self.index)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegisterSet {
    Bool,
    Int4,
    Float4,
    Sampler,
}

/// A variable of the shader, from its constant table
#[derive(Clone, Debug)]
pub struct Constant {
    pub name: String,
    pub set: RegisterSet,
    pub register: usize,
    pub count: usize,
    /// The values it starts with, as they are in memory: four numbers per register, or one for bools
    pub defaults: Vec<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Register {
    Temp,
    Input,
    Const,
    /// The address register of vertex shaders, or a texture coordinate of pixel shaders before 3.0
    AddressOrTexture,
    RasterOut,
    ColourOutOld,
    Output,
    ConstInt,
    ColourOut,
    DepthOut,
    Sampler,
    ConstBool,
    Loop,
    Misc,
    Label,
    Predicate,
}

/// Register `number + offset`, where the offset is a component of the address register or the loop counter
#[derive(Clone, Copy, Debug)]
struct Relative {
    from_loop: bool,
    component: u8,
}

#[derive(Clone, Debug)]
struct Operand {
    register: Register,
    number: usize,
    relative: Option<Relative>,
    /// Written components of a destination
    mask: u8,
    /// Two bits per component of a source
    swizzle: u8,
    modifier: u8,
    saturate: bool,
    /// Pixel shaders 1.x can multiply a result by a power of two
    shift: i8,
}

#[derive(Clone, Debug)]
struct Instruction {
    op: u16,
    /// The comparison of an instruction that compares, or the kind of a texture lookup
    control: u8,
    destination: Option<Operand>,
    predicate: Option<Operand>,
    sources: Vec<Operand>,
}

#[derive(Clone, Copy, Debug)]
struct Declaration {
    semantic: Semantic,
    register: usize,
    mask: u8,
}

/// A shader taken apart
#[derive(Clone, Debug)]
pub struct Shader {
    pub stage: Stage,
    pub version: (u8, u8),
    pub constants: Vec<Constant>,
    /// Which samplers it reads, as bits
    pub samplers: u32,
    code: Vec<Instruction>,
    inputs: Vec<Declaration>,
    outputs: Vec<Declaration>,
    floats: BTreeMap<usize, [f32; 4]>,
    ints: BTreeMap<usize, [i32; 4]>,
    bools: BTreeMap<usize, bool>,
    temps: BTreeSet<usize>,
    /// Texture coordinates (tN) that pixel shaders before 3.0 use
    textures: BTreeSet<usize>,
    colour_outputs: BTreeSet<usize>,
    uses_position: bool,
    uses_face: bool,
    writes_depth: bool,
    has_labels: bool,
}

mod op {
    pub const NOP: u16 = 0;
    pub const MOV: u16 = 1;
    pub const ADD: u16 = 2;
    pub const SUB: u16 = 3;
    pub const MAD: u16 = 4;
    pub const MUL: u16 = 5;
    pub const RCP: u16 = 6;
    pub const RSQ: u16 = 7;
    pub const DP3: u16 = 8;
    pub const DP4: u16 = 9;
    pub const MIN: u16 = 10;
    pub const MAX: u16 = 11;
    pub const SLT: u16 = 12;
    pub const SGE: u16 = 13;
    pub const EXP: u16 = 14;
    pub const LOG: u16 = 15;
    pub const LIT: u16 = 16;
    pub const DST: u16 = 17;
    pub const LRP: u16 = 18;
    pub const FRC: u16 = 19;
    pub const M4X4: u16 = 20;
    pub const M4X3: u16 = 21;
    pub const M3X4: u16 = 22;
    pub const M3X3: u16 = 23;
    pub const M3X2: u16 = 24;
    pub const CALL: u16 = 25;
    pub const CALLNZ: u16 = 26;
    pub const LOOP: u16 = 27;
    pub const RET: u16 = 28;
    pub const ENDLOOP: u16 = 29;
    pub const LABEL: u16 = 30;
    pub const DCL: u16 = 31;
    pub const POW: u16 = 32;
    pub const CRS: u16 = 33;
    pub const SGN: u16 = 34;
    pub const ABS: u16 = 35;
    pub const NRM: u16 = 36;
    pub const SINCOS: u16 = 37;
    pub const REP: u16 = 38;
    pub const ENDREP: u16 = 39;
    pub const IF: u16 = 40;
    pub const IFC: u16 = 41;
    pub const ELSE: u16 = 42;
    pub const ENDIF: u16 = 43;
    pub const BREAK: u16 = 44;
    pub const BREAKC: u16 = 45;
    pub const MOVA: u16 = 46;
    pub const DEFB: u16 = 47;
    pub const DEFI: u16 = 48;
    pub const TEXCOORD: u16 = 64;
    pub const TEXKILL: u16 = 65;
    pub const TEX: u16 = 66;
    pub const EXPP: u16 = 78;
    pub const LOGP: u16 = 79;
    pub const CND: u16 = 80;
    pub const DEF: u16 = 81;
    pub const CMP: u16 = 88;
    pub const DP2ADD: u16 = 90;
    pub const DSX: u16 = 91;
    pub const DSY: u16 = 92;
    pub const TEXLDD: u16 = 93;
    pub const SETP: u16 = 94;
    pub const TEXLDL: u16 = 95;
    pub const BREAKP: u16 = 96;
    pub const PHASE: u16 = 0xFFFD;
    pub const COMMENT: u16 = 0xFFFE;
    pub const END: u16 = 0xFFFF;

    /// Whether an instruction's first operand is where its result goes
    pub fn has_destination(op: u16) -> bool {
        !matches!(
            op,
            NOP | CALL
                | CALLNZ
                | LOOP
                | RET
                | ENDLOOP
                | LABEL
                | REP
                | ENDREP
                | IF
                | IFC
                | ELSE
                | ENDIF
                | BREAK
                | BREAKC
                | BREAKP
                | PHASE
        )
    }
}

/// 'CTAB'
const CONSTANT_TABLE: u32 = 0x4241_5443;

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    bytes.get(at..at.checked_add(4)?).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn u16_at(bytes: &[u8], at: usize) -> Option<usize> {
    bytes.get(at..at.checked_add(2)?).map(|b| usize::from(u16::from_le_bytes([b[0], b[1]])))
}

fn constant_table(bytes: &[u8]) -> Option<Vec<Constant>> {
    let count = u32_at(bytes, 12)? as usize;
    let first = u32_at(bytes, 16)? as usize;
    let mut constants = Vec::new();
    for i in 0..count.min(1024) {
        let entry = first.checked_add(i * 20)?;
        let name = u32_at(bytes, entry)? as usize;
        let name = bytes.get(name..)?.split(|&b| b == 0).next()?;
        let set = match u16_at(bytes, entry + 4)? {
            0 => RegisterSet::Bool,
            1 => RegisterSet::Int4,
            2 => RegisterSet::Float4,
            3 => RegisterSet::Sampler,
            _ => continue,
        };
        let register = u16_at(bytes, entry + 6)?;
        let count = u16_at(bytes, entry + 8)?;
        let defaults = match u32_at(bytes, entry + 16)? as usize {
            0 => Vec::new(),
            at => {
                let numbers = match set {
                    RegisterSet::Float4 | RegisterSet::Int4 => count * 4,
                    RegisterSet::Bool => count,
                    RegisterSet::Sampler => 0,
                };
                (0..numbers).map_while(|n| u32_at(bytes, at + n * 4)).collect()
            },
        };
        constants.push(Constant { name: String::from_utf8_lossy(name).into_owned(), set, register, count, defaults });
    }
    Some(constants)
}

fn operand(token: u32, following: Option<u32>, version: (u8, u8), stage: Stage) -> Option<Operand> {
    let kind = ((token >> 28) & 7) | ((token >> 8) & 0x18);
    let mut number = (token & 0x7FF) as usize;
    let register = match kind {
        // (16 is a temporary register of lower precision)
        0 | 16 => Register::Temp,
        1 => Register::Input,
        2 => Register::Const,
        3 => Register::AddressOrTexture,
        4 => Register::RasterOut,
        5 => Register::ColourOutOld,
        6 => Register::Output,
        7 => Register::ConstInt,
        8 => Register::ColourOut,
        9 => Register::DepthOut,
        10 => Register::Sampler,
        11..=13 => {
            number += 2048 * (kind as usize - 10);
            Register::Const
        },
        14 => Register::ConstBool,
        15 => Register::Loop,
        17 => Register::Misc,
        18 => Register::Label,
        19 => Register::Predicate,
        _ => return None,
    };
    let relative = (token & 0x2000 != 0).then(|| match following {
        Some(address) => Relative {
            from_loop: ((address >> 28) & 7) | ((address >> 8) & 0x18) == 15,
            component: ((address >> 16) & 3) as u8,
        },
        None => Relative { from_loop: false, component: 0 },
    });
    let shift = ((token >> 24) & 15) as i8;
    Some(Operand {
        register,
        number,
        relative,
        mask: ((token >> 16) & 15) as u8,
        swizzle: ((token >> 16) & 0xFF) as u8,
        modifier: ((token >> 24) & 15) as u8,
        saturate: token & 0x10_0000 != 0,
        shift: match (stage, version.0) {
            (Stage::Pixel, 0 | 1) => if shift > 7 { shift - 16 } else { shift },
            _ => 0,
        },
    })
}

/// Whether what a game gives is a whole shader: the extension's own check, before it hands it to Direct3D
pub fn well_formed(bytes: &[u8]) -> bool {
    if bytes.len() % 4 != 0 || bytes.len() < 8 {
        return false
    }
    // The first comment, which holds the constant table, is skipped by its length
    let mut at = u16_at(bytes, 6).unwrap_or(0) + 2;
    if (at + 1) * 4 >= bytes.len() {
        return false
    }
    loop {
        match u32_at(bytes, at * 4) {
            Some(token) if token & 0xFFFF == u32::from(op::END) => return true,
            Some(token) => at += 1 + ((token >> 24) & 15) as usize,
            None => return false,
        }
    }
}

/// Which of the two kinds of shader this is by its first number
pub fn stage_of(bytes: &[u8]) -> Option<Stage> {
    match u16_at(bytes, 2) {
        Some(0xFFFE) => Some(Stage::Vertex),
        Some(0xFFFF) => Some(Stage::Pixel),
        _ => None,
    }
}

impl Shader {
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        let stage = stage_of(bytes).ok_or("not a Direct3D 9 shader")?;
        let tokens: Vec<u32> =
            bytes.chunks_exact(4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
        let version = ((tokens[0] >> 8) as u8, tokens[0] as u8);
        if !(1..=3).contains(&version.0) {
            return Err(format!("shader version {}.{}", version.0, version.1))
        }
        let mut shader = Self {
            stage,
            version,
            constants: Vec::new(),
            samplers: 0,
            code: Vec::new(),
            inputs: Vec::new(),
            outputs: Vec::new(),
            floats: BTreeMap::new(),
            ints: BTreeMap::new(),
            bools: BTreeMap::new(),
            temps: BTreeSet::new(),
            textures: BTreeSet::new(),
            colour_outputs: BTreeSet::new(),
            uses_position: false,
            uses_face: false,
            writes_depth: false,
            has_labels: false,
        };
        let mut at = 1;
        loop {
            let token = *tokens.get(at).ok_or("no end")?;
            at += 1;
            let opcode = token as u16;
            if opcode == op::END {
                break
            }
            if opcode == op::COMMENT {
                let length = (token >> 16) as usize & 0x7FFF;
                if tokens.get(at) == Some(&CONSTANT_TABLE) && shader.constants.is_empty() {
                    let table = bytes.get((at + 1) * 4..(at + length) * 4).unwrap_or(&[]);
                    shader.constants = constant_table(table).unwrap_or_default();
                }
                at += length;
                continue
            }
            let length = match opcode {
                _ if version.0 >= 2 => (token >> 24) as usize & 15,
                op::DEF | op::DEFI => 5,
                op::DEFB => 2,
                // Before version 2, instructions don't say how long they are, but only operands have the top bit
                _ => tokens[at..].iter().take_while(|&&t| t & 0x8000_0000 != 0).count(),
            };
            let operands = tokens.get(at..at + length).ok_or("cut off")?;
            at += length;
            shader.instruction(token, operands)?;
        }
        shader.declare_colours();
        Ok(shader)
    }

    fn instruction(&mut self, token: u32, tokens: &[u32]) -> Result<(), String> {
        let opcode = token as u16;
        let (version, stage) = (self.version, self.stage);
        let missing = || format!("instruction {} without its operands", opcode);
        match opcode {
            op::NOP | op::PHASE => return Ok(()),
            op::DEF | op::DEFI => {
                let [to, a, b, c, d] = tokens else { return Err(missing()) };
                let number = (to & 0x7FF) as usize;
                if opcode == op::DEF {
                    self.floats.insert(number, [*a, *b, *c, *d].map(f32::from_bits));
                } else {
                    self.ints.insert(number, [*a, *b, *c, *d].map(|x| x as i32));
                }
                return Ok(())
            },
            op::DEFB => {
                let [to, value] = tokens else { return Err(missing()) };
                self.bools.insert((to & 0x7FF) as usize, *value != 0);
                return Ok(())
            },
            op::DCL => {
                let [usage, register] = tokens else { return Err(missing()) };
                let register = operand(*register, None, version, stage).ok_or("unknown register")?;
                self.declaration(*usage, &register);
                return Ok(())
            },
            _ => (),
        }

        let mut tokens = tokens.iter().copied();
        let mut next = || -> Result<Option<Operand>, String> {
            let Some(token) = tokens.next() else { return Ok(None) };
            // From version 2 on, the register an operand is relative to comes after it
            let following = if version.0 >= 2 && token & 0x2000 != 0 { tokens.next() } else { None };
            operand(token, following, version, stage).map(Some).ok_or_else(|| "unknown register".into())
        };
        let destination = if op::has_destination(opcode) { Some(next()?.ok_or_else(missing)?) } else { None };
        let predicate =
            if version.0 >= 2 && token & 0x1000_0000 != 0 { Some(next()?.ok_or_else(missing)?) } else { None };
        let mut sources = Vec::new();
        while let Some(source) = next()? {
            sources.push(source);
        }

        let wanted = match opcode {
            op::RET | op::ENDLOOP | op::ELSE | op::ENDIF | op::ENDREP | op::BREAK => 0,
            op::TEXKILL => 0,
            op::TEXCOORD => usize::from(version == (1, 4)),
            op::TEX => match version {
                (1, 4) => 1,
                (1, _) => 0,
                _ => 2,
            },
            op::MOV | op::RCP | op::RSQ | op::EXP | op::LOG | op::LIT | op::FRC | op::CALL | op::LABEL => 1,
            op::ABS | op::NRM | op::SINCOS | op::REP | op::IF | op::MOVA | op::EXPP | op::LOGP => 1,
            op::DSX | op::DSY | op::BREAKP | op::SGN => 1,
            op::ADD | op::SUB | op::MUL | op::DP3 | op::DP4 | op::MIN | op::MAX | op::SLT | op::SGE => 2,
            op::DST | op::M4X4 | op::M4X3 | op::M3X4 | op::M3X3 | op::M3X2 | op::CALLNZ | op::LOOP => 2,
            op::POW | op::CRS | op::IFC | op::BREAKC | op::SETP | op::TEXLDL => 2,
            op::MAD | op::LRP | op::CND | op::CMP | op::DP2ADD => 3,
            op::TEXLDD => 4,
            _ => return Err(format!("unknown instruction {}", opcode)),
        };
        if sources.len() < wanted {
            return Err(missing())
        }

        for o in destination.iter().chain(&sources) {
            if o.relative.is_some() && o.register != Register::Const {
                return Err("a relative register that isn't a constant".into())
            }
            match (o.register, stage) {
                (Register::Temp, _) => {
                    self.temps.insert(o.number);
                },
                (Register::AddressOrTexture, Stage::Pixel) => {
                    self.textures.insert(o.number);
                },
                (Register::ColourOut, _) => {
                    self.colour_outputs.insert(o.number);
                },
                (Register::DepthOut, _) => self.writes_depth = true,
                (Register::Sampler, _) => self.samplers |= 1 << (o.number & 31),
                (Register::Misc, _) if o.number == 0 => self.uses_position = true,
                (Register::Misc, _) => self.uses_face = true,
                _ => (),
            }
        }
        // Before version 2, a texture is looked up in the sampler with the number of the register it goes to
        if matches!(opcode, op::TEX) && version.0 < 2 {
            if let Some(to) = &destination {
                self.samplers |= 1 << (to.number & 31);
            }
        }
        self.has_labels |= opcode == op::LABEL;
        self.code.push(Instruction { op: opcode, control: (token >> 16) as u8, destination, predicate, sources });
        Ok(())
    }

    fn declaration(&mut self, usage: u32, register: &Operand) {
        let mut semantic = Semantic { usage: (usage & 31) as u8, index: ((usage >> 16) & 15) as u8 };
        let mask = register.mask;
        match (self.stage, register.register) {
            (_, Register::Sampler) => self.samplers |= 1 << (register.number & 31),
            (Stage::Vertex, Register::Input) => {
                self.inputs.push(Declaration { semantic, register: register.number, mask })
            },
            (Stage::Vertex, Register::Output) => {
                self.outputs.push(Declaration { semantic, register: register.number, mask })
            },
            (Stage::Pixel, Register::Input) => {
                if self.version.0 < 3 {
                    // v0 and v1 are always the two colours there
                    semantic = Semantic { usage: Semantic::COLOUR.usage, index: register.number as u8 };
                }
                self.inputs.push(Declaration { semantic, register: register.number, mask })
            },
            (Stage::Pixel, Register::AddressOrTexture) => {
                self.textures.insert(register.number);
            },
            (Stage::Pixel, Register::Misc) if register.number == 0 => self.uses_position = true,
            (Stage::Pixel, Register::Misc) => self.uses_face = true,
            _ => (),
        }
    }

    /// Pixel shaders before 2.0 don't have to declare the colours they read
    fn declare_colours(&mut self) {
        if self.stage == Stage::Pixel && self.version.0 < 2 {
            for number in 0..2 {
                if self.reads(Register::Input, number) && !self.inputs.iter().any(|i| i.register == number) {
                    let semantic = Semantic { usage: Semantic::COLOUR.usage, index: number as u8 };
                    self.inputs.push(Declaration { semantic, register: number, mask: 15 });
                }
            }
        }
    }

    fn reads(&self, register: Register, number: usize) -> bool {
        self.code.iter().flat_map(|i| &i.sources).any(|o| o.register == register && o.number == number)
    }

    /// How many samplers a game can give this kind of shader textures for
    pub fn sampler_count(&self) -> u32 {
        if self.stage == Stage::Vertex { 4 } else { 8 }
    }

    /// The variable with this name
    pub fn constant(&self, name: &str) -> Option<&Constant> {
        self.constants.iter().find(|c| c.name == name)
    }

    /// Where a vertex shader takes each value of a vertex from: the renderer's own vertices have theirs in the first
    /// five places (see vertex.glsl), and the others are given in the order they're declared
    pub fn attributes(&self) -> Vec<(Semantic, u32)> {
        let mut next = 5;
        let mut attributes: Vec<(Semantic, u32)> = Vec::new();
        for input in &self.inputs {
            if attributes.iter().any(|(semantic, _)| *semantic == input.semantic) {
                continue
            }
            let place = attribute_place(input.semantic).unwrap_or_else(|| {
                next += 1;
                next - 1
            });
            if place < 16 {
                attributes.push((input.semantic, place));
            }
        }
        attributes
    }

    /// What a pixel shader takes from the vertex shader
    pub fn wanted(&self) -> BTreeSet<Semantic> {
        let inputs = self.inputs.iter().map(|i| i.semantic);
        let textures =
            self.textures.iter().map(|&n| Semantic { usage: Semantic::TEXCOORD.usage, index: n as u8 });
        inputs.chain(textures).filter(|s| *s != Semantic::POSITION).collect()
    }

    /// Whether fog is still put over what this pixel shader gives
    pub fn takes_fog(&self) -> bool {
        self.version.0 < 3
    }
}

/// The places of a vertex's values that don't depend on the shader
pub fn attribute_place(semantic: Semantic) -> Option<u32> {
    match semantic {
        Semantic::POSITION => Some(0),
        Semantic::COLOUR => Some(1),
        Semantic::TEXCOORD => Some(2),
        Semantic::NORMAL => Some(3),
        _ => None,
    }
}

const LETTERS: [char; 4] = ['x', 'y', 'z', 'w'];

fn mask_text(mask: u8) -> String {
    (0..4).filter(|i| mask & (1 << i) != 0).map(|i| LETTERS[i]).collect()
}

fn swizzle_text(swizzle: u8) -> String {
    (0..4).map(|i| LETTERS[usize::from((swizzle >> (i * 2)) & 3)]).collect()
}

/// A number GLSL reads back as the same one. (It has no way to write infinities and NaN.)
fn number(x: f32) -> String {
    if x.is_nan() {
        "0.0".into()
    } else if x.is_infinite() {
        if x > 0.0 { "3.4028234e38".into() } else { "-3.4028234e38".into() }
    } else {
        format!("{:?}", x)
    }
}

fn comparison(control: u8) -> (&'static str, &'static str) {
    match control & 7 {
        1 => (">", "greaterThan"),
        2 => ("==", "equal"),
        3 => (">=", "greaterThanEqual"),
        4 => ("<", "lessThan"),
        5 => ("!=", "notEqual"),
        6 => ("<=", "lessThanEqual"),
        _ => ("==", "equal"),
    }
}

/// Writes a shader's code out
struct Writer<'a> {
    shader: &'a Shader,
    text: String,
    indent: usize,
    /// The numbers of the loops being in, and whether each one changes the loop counter
    loops: Vec<(usize, bool)>,
    loop_count: usize,
}

impl<'a> Writer<'a> {
    fn new(shader: &'a Shader) -> Self {
        Self { shader, text: String::new(), indent: 1, loops: Vec::new(), loop_count: 0 }
    }

    fn line(&mut self, text: &str) {
        for _ in 0..self.indent {
            self.text.push_str("    ");
        }
        self.text.push_str(text);
        self.text.push('\n');
    }

    fn vertex(&self) -> bool {
        self.shader.stage == Stage::Vertex
    }

    /// The letter that starts the names of what belongs to this kind of shader
    fn prefix(&self) -> char {
        if self.vertex() { 'v' } else { 'p' }
    }

    /// The register itself, without swizzles or modifiers. `plus` is for the rows of a matrix.
    fn register(&self, o: &Operand, plus: usize) -> String {
        let n = o.number + plus;
        match o.register {
            Register::Temp => format!("r{}", n),
            Register::Input => format!("v{}", n),
            Register::Const => {
                if let Some(relative) = o.relative {
                    let last = if self.vertex() { 255 } else { 223 };
                    let offset = if relative.from_loop {
                        "aL".to_string()
                    } else {
                        format!("a0.{}", LETTERS[usize::from(relative.component)])
                    };
                    format!("{}f[clamp({} + {}, 0, {})]", self.prefix(), n, offset, last)
                } else if let Some(value) = self.shader.floats.get(&n) {
                    let [a, b, c, d] = value.map(number);
                    format!("vec4({}, {}, {}, {})", a, b, c, d)
                } else if n < if self.vertex() { 256 } else { 224 } {
                    format!("{}f[{}]", self.prefix(), n)
                } else {
                    "vec4(0.0)".into()
                }
            },
            Register::AddressOrTexture if self.vertex() => "vec4(a0)".into(),
            Register::AddressOrTexture => format!("t{}", n),
            Register::RasterOut => ["o_position", "o_fog", "o_size"].get(n).copied().unwrap_or("o_position").into(),
            Register::ColourOutOld => format!("o_colour{}", n & 1),
            Register::Output if self.shader.version.0 < 3 => format!("o_texture{}", n & 7),
            Register::Output => format!("o{}", n),
            Register::ConstInt => {
                if let Some([a, b, c, d]) = self.shader.ints.get(&n) {
                    format!("ivec4({}, {}, {}, {})", a, b, c, d)
                } else {
                    format!("{}i[{}]", self.prefix(), n.min(15))
                }
            },
            Register::ColourOut => format!("oC{}", n),
            Register::DepthOut => "o_depth".into(),
            Register::Sampler => format!("{}s{}", self.prefix(), n),
            Register::ConstBool => {
                if let Some(value) = self.shader.bools.get(&n) {
                    value.to_string()
                } else {
                    format!("({}b[{}].x != 0)", self.prefix(), n.min(15))
                }
            },
            Register::Loop => "vec4(aL)".into(),
            Register::Misc if n == 0 => "v_pos".into(),
            Register::Misc => "v_face".into(),
            Register::Label => format!("label{}", n),
            Register::Predicate => "p0".into(),
        }
    }

    /// A source with its swizzle and modifier, as a vec4
    fn source(&self, o: &Operand) -> String {
        self.source_row(o, 0)
    }

    fn source_row(&self, o: &Operand, plus: usize) -> String {
        let mut text = self.register(o, plus);
        // xyzw
        if o.swizzle != 0xE4 {
            text = format!("{}.{}", text, swizzle_text(o.swizzle));
        }
        match o.modifier {
            1 => format!("(-{})", text),
            2 => format!("({} - 0.5)", text),
            3 => format!("(0.5 - {})", text),
            4 => format!("({} * 2.0 - 1.0)", text),
            5 => format!("(1.0 - {} * 2.0)", text),
            6 => format!("(1.0 - {})", text),
            7 => format!("({} * 2.0)", text),
            8 => format!("({} * -2.0)", text),
            9 => format!("({} / {}.z)", text, self.register(o, plus)),
            10 => format!("({} / {}.w)", text, self.register(o, plus)),
            11 => format!("abs({})", text),
            12 => format!("(-abs({}))", text),
            _ => text,
        }
    }

    /// One number: the first component a source's swizzle picks
    fn scalar(&self, o: &Operand) -> String {
        format!("{}.x", self.source(o))
    }

    /// A condition from a bool register or the predicate register
    fn condition(&self, o: &Operand) -> String {
        let text = match o.register {
            Register::Predicate => format!("p0.{}", LETTERS[usize::from(o.swizzle & 3)]),
            _ => self.register(o, 0),
        };
        if o.modifier == 13 { format!("!{}", text) } else { text }
    }

    /// Puts a vec4 where an instruction's result goes
    fn assign(&mut self, i: &Instruction, value: &str) {
        let Some(to) = &i.destination else { return };
        let mut value = value.to_string();
        if to.shift != 0 {
            value = format!("({} * {})", value, number(2.0f32.powi(to.shift.into())));
        }
        if to.saturate {
            value = format!("clamp({}, 0.0, 1.0)", value);
        }
        let name = self.register(to, 0);
        let mask = if to.mask == 0 { 15 } else { to.mask };
        // These hold a single number
        let single = matches!(to.register, Register::DepthOut)
            || (matches!(to.register, Register::RasterOut) && to.number != 0);
        let (target, value) = if single {
            (name, format!("({}).x", value))
        } else if mask == 15 {
            (name, value)
        } else {
            let mask = mask_text(mask);
            (format!("{}.{}", name, mask), format!("({}).{}", value, mask))
        };
        match &i.predicate {
            None => self.line(&format!("{} = {};", target, value)),
            Some(p) => {
                let first = p.swizzle & 3;
                if single || p.swizzle == first * 0x55 {
                    let condition = self.condition(p);
                    self.line(&format!("if ({}) {} = {};", condition, target, value));
                } else {
                    let mut which = format!("p0.{}", swizzle_text(p.swizzle));
                    if p.modifier == 13 {
                        which = format!("not({})", which);
                    }
                    let which = if mask == 15 { which } else { format!("({}).{}", which, mask_text(mask)) };
                    if mask.count_ones() == 1 {
                        self.line(&format!("if ({}) {} = {};", which, target, value));
                    } else {
                        self.line(&format!("{} = mix({}, {}, {});", target, target, value, which));
                    }
                }
            },
        }
    }

    /// Looks a texture up at a vec4 of coordinates
    fn lookup(&self, sampler: usize, coordinates: &str) -> String {
        let p = self.prefix();
        // The texture being drawn is where its vertices say
        let place = if sampler == 0 && !self.vertex() {
            "frag_atlas_xywh".to_string()
        } else {
            format!("{}s_place[{}]", p, sampler)
        };
        format!(
            "gm8p_sample({p}s{n}, {place}, {p}s_mode[{n}], {p}s_border[{n}], {coordinates})",
            p = p,
            n = sampler,
            place = place,
            coordinates = coordinates
        )
    }

    fn instruction(&mut self, i: &Instruction) -> Result<(), String> {
        let s = |n: usize| self.source(&i.sources[n]);
        let x = |n: usize| self.scalar(&i.sources[n]);
        let value = match i.op {
            op::MOV => {
                let to_address = self.vertex()
                    && i.destination.as_ref().map_or(false, |d| d.register == Register::AddressOrTexture);
                if to_address {
                    // Vertex shaders 1.1 set the address register with this, rounding down
                    return self.set_address(i, "floor", "")
                }
                s(0)
            },
            op::MOVA => return self.set_address(i, "floor", " + 0.5"),
            op::ADD => format!("({} + {})", s(0), s(1)),
            op::SUB => format!("({} - {})", s(0), s(1)),
            op::MAD => format!("({} * {} + {})", s(0), s(1), s(2)),
            op::MUL => format!("({} * {})", s(0), s(1)),
            op::RCP => format!("vec4(gm8p_rcp({}))", x(0)),
            op::RSQ => format!("vec4(gm8p_rsq({}))", x(0)),
            op::DP3 => format!("vec4(dot({}.xyz, {}.xyz))", s(0), s(1)),
            op::DP4 => format!("vec4(dot({}, {}))", s(0), s(1)),
            op::MIN => format!("min({}, {})", s(0), s(1)),
            op::MAX => format!("max({}, {})", s(0), s(1)),
            op::SLT => format!("vec4(lessThan({}, {}))", s(0), s(1)),
            op::SGE => format!("vec4(greaterThanEqual({}, {}))", s(0), s(1)),
            op::EXPP if self.shader.version.0 < 2 => {
                let x = x(0);
                format!("vec4(exp2(floor({x})), fract({x}), exp2({x}), 1.0)", x = x)
            },
            op::EXP | op::EXPP => format!("vec4(exp2({}))", x(0)),
            op::LOG | op::LOGP => format!("vec4(gm8p_log({}))", x(0)),
            op::LIT => format!("gm8p_lit({})", s(0)),
            op::DST => format!("vec4(1.0, {a}.y * {b}.y, {a}.z, {b}.w)", a = s(0), b = s(1)),
            op::LRP => format!("mix({}, {}, {})", s(2), s(1), s(0)),
            op::FRC => format!("fract({})", s(0)),
            op::M4X4 | op::M4X3 | op::M3X4 | op::M3X3 | op::M3X2 => {
                let (columns, rows) = match i.op {
                    op::M4X4 => ("", 4),
                    op::M4X3 => ("", 3),
                    op::M3X4 => (".xyz", 4),
                    op::M3X3 => (".xyz", 3),
                    _ => (".xyz", 2),
                };
                let of = s(0);
                let numbers: Vec<String> = (0..4)
                    .map(|row| {
                        if row < rows {
                            format!("dot({}{}, {}{})", of, columns, self.source_row(&i.sources[1], row), columns)
                        } else {
                            "0.0".into()
                        }
                    })
                    .collect();
                format!("vec4({})", numbers.join(", "))
            },
            op::POW => format!("vec4(gm8p_pow({}, {}))", x(0), x(1)),
            op::CRS => format!("vec4(cross({}.xyz, {}.xyz), 1.0)", s(0), s(1)),
            op::SGN => format!("sign({})", s(0)),
            op::ABS => format!("abs({})", s(0)),
            op::NRM => format!("gm8p_nrm({})", s(0)),
            op::SINCOS => format!("vec4(cos({x}), sin({x}), 0.0, 0.0)", x = x(0)),
            op::CND => format!("mix({}, {}, greaterThan({}, vec4(0.5)))", s(2), s(1), s(0)),
            op::CMP => format!("mix({}, {}, greaterThanEqual({}, vec4(0.0)))", s(2), s(1), s(0)),
            op::DP2ADD => format!("vec4(dot({}.xy, {}.xy) + {})", s(0), s(1), x(2)),
            op::DSX => format!("dFdx({})", s(0)),
            op::DSY => format!("dFdy({})", s(0)),
            op::TEX => match (self.shader.version, &i.destination) {
                ((0 | 1, minor), Some(to)) => {
                    let coordinates = if minor == 4 { s(0) } else { format!("t{}", to.number) };
                    self.lookup(to.number, &format!("({}).xy", coordinates))
                },
                _ => {
                    let sampler = i.sources[1].number;
                    match i.control & 3 {
                        // Divided by the last coordinate first
                        1 => {
                            let at = s(0);
                            self.lookup(sampler, &format!("({at}).xy / ({at}).w", at = at))
                        },
                        _ => self.lookup(sampler, &format!("({}).xy", s(0))),
                    }
                },
            },
            // GameMaker's textures have no smaller versions, so which one to look at doesn't matter
            op::TEXLDL | op::TEXLDD => self.lookup(i.sources[1].number, &format!("({}).xy", s(0))),
            op::TEXCOORD => match (&i.destination, i.sources.first()) {
                (Some(_), Some(from)) => self.source(from),
                (Some(to), None) => format!("clamp(t{}, 0.0, 1.0)", to.number),
                _ => return Ok(()),
            },
            op::TEXKILL => {
                let Some(what) = &i.destination else { return Ok(()) };
                let name = self.register(what, 0);
                let test = if self.shader.version.0 >= 2 {
                    format!("any(lessThan({}, vec4(0.0)))", name)
                } else {
                    format!("any(lessThan({}.xyz, vec3(0.0)))", name)
                };
                let condition = i.predicate.as_ref().map(|p| self.condition(p));
                match condition {
                    Some(p) => self.line(&format!("if ({} && {}) discard;", p, test)),
                    None => self.line(&format!("if ({}) discard;", test)),
                }
                return Ok(())
            },
            op::SETP => {
                let (a, b) = (s(0), s(1));
                let mask = i.destination.as_ref().map_or(15, |d| if d.mask == 0 { 15 } else { d.mask });
                let function = comparison(i.control).1;
                let text = if mask == 15 {
                    format!("p0 = {}({}, {});", function, a, b)
                } else {
                    let mask = mask_text(mask);
                    format!("p0.{} = {}({}, {}).{};", mask, function, a, b, mask)
                };
                self.line(&text);
                return Ok(())
            },
            op::IF => {
                let text = format!("if ({}) {{", self.condition(&i.sources[0]));
                self.line(&text);
                self.indent += 1;
                return Ok(())
            },
            op::IFC => {
                let text = format!("if ({} {} {}) {{", x(0), comparison(i.control).0, x(1));
                self.line(&text);
                self.indent += 1;
                return Ok(())
            },
            op::ELSE => {
                self.indent = self.indent.saturating_sub(1).max(1);
                self.line("} else {");
                self.indent += 1;
                return Ok(())
            },
            op::ENDIF => {
                self.indent = self.indent.saturating_sub(1).max(1);
                self.line("}");
                return Ok(())
            },
            op::REP => {
                let times = self.register(&i.sources[0], 0);
                let n = self.loop_count;
                self.loop_count += 1;
                self.loops.push((n, false));
                self.line(&format!("for (int i{n} = 0; i{n} < {times}.x; i{n}++) {{", n = n, times = times));
                self.indent += 1;
                return Ok(())
            },
            op::LOOP => {
                let times = self.register(&i.sources[1], 0);
                let n = self.loop_count;
                self.loop_count += 1;
                self.loops.push((n, true));
                self.line(&format!("int outer{} = aL;", n));
                self.line(&format!("aL = {}.y;", times));
                self.line(&format!(
                    "for (int i{n} = 0; i{n} < {times}.x; i{n}++, aL += {times}.z) {{",
                    n = n,
                    times = times
                ));
                self.indent += 1;
                return Ok(())
            },
            op::ENDREP | op::ENDLOOP => {
                self.indent = self.indent.saturating_sub(1).max(1);
                self.line("}");
                if let Some((n, true)) = self.loops.pop() {
                    self.line(&format!("aL = outer{};", n));
                }
                return Ok(())
            },
            op::BREAK => {
                self.line("break;");
                return Ok(())
            },
            op::BREAKC => {
                let text = format!("if ({} {} {}) break;", x(0), comparison(i.control).0, x(1));
                self.line(&text);
                return Ok(())
            },
            op::BREAKP => {
                let text = format!("if ({}) break;", self.condition(&i.sources[0]));
                self.line(&text);
                return Ok(())
            },
            op::CALL => {
                let text = format!("{}();", self.register(&i.sources[0], 0));
                self.line(&text);
                return Ok(())
            },
            op::CALLNZ => {
                let text = format!("if ({}) {}();", self.condition(&i.sources[1]), self.register(&i.sources[0], 0));
                self.line(&text);
                return Ok(())
            },
            // (The functions are written by `body`)
            op::RET | op::LABEL => return Ok(()),
            other => return Err(format!("instruction {}", other)),
        };
        self.assign(i, &value);
        Ok(())
    }

    fn set_address(&mut self, i: &Instruction, round: &str, plus: &str) -> Result<(), String> {
        let Some(to) = &i.destination else { return Ok(()) };
        let mask = mask_text(if to.mask == 0 { 15 } else { to.mask });
        let text = format!("a0.{} = ivec4({}({}{})).{};", mask, round, self.source(&i.sources[0]), plus, mask);
        self.line(&text);
        Ok(())
    }

    /// The registers' variables
    fn registers(&self) -> String {
        let mut text = String::new();
        let shader = self.shader;
        for n in &shader.temps {
            let _ = writeln!(text, "vec4 r{} = vec4(0.0);", n);
        }
        let _ = writeln!(text, "bvec4 p0 = bvec4(false);");
        let _ = writeln!(text, "int aL = 0;");
        text
    }

    /// The code as functions: `shader_main`, and one for each label
    fn body(&mut self) -> Result<String, String> {
        let shader = self.shader;
        // Functions have to come before what calls them
        let first = shader.code.iter().position(|i| i.op == op::LABEL).unwrap_or(shader.code.len());
        let mut text = String::new();
        let mut functions: Vec<(String, &[Instruction])> = Vec::new();
        let mut rest = &shader.code[first..];
        while let Some(label) = rest.first() {
            let length = rest[1..].iter().position(|i| i.op == op::LABEL).map_or(rest.len(), |n| n + 1);
            functions.push((self.register(&label.sources[0], 0), &rest[1..length]));
            rest = &rest[length..];
        }
        for (name, _) in &functions {
            let _ = writeln!(text, "void {}();", name);
        }
        functions.push(("shader_main".into(), &shader.code[..first]));
        for (name, code) in functions {
            self.text.clear();
            self.indent = 1;
            for i in code {
                self.instruction(i)?;
            }
            let _ = write!(text, "void {}() {{\n{}}}\n", name, self.text);
        }
        Ok(text)
    }

    /// The samplers
    fn uniforms(&self) -> String {
        let used = (0..self.shader.sampler_count()).filter(|n| self.shader.samplers & (1 << n) != 0);
        used.map(|n| format!("uniform sampler2D {}s{};\n", self.prefix(), n)).collect()
    }
}

/// GLSL for a vertex shader. `wanted` is what the pixel shader it's used with takes, or None for GameMaker's own way
/// of drawing. It comes after direct3d.glsl and direct3d_vertex.glsl.
pub fn vertex_glsl(shader: &Shader, wanted: Option<&BTreeSet<Semantic>>) -> Result<String, String> {
    let mut writer = Writer::new(shader);
    let mut text = writer.uniforms();
    for (semantic, place) in shader.attributes() {
        let _ = writeln!(text, "layout (location = {}) in vec4 in_{};", place, semantic.name());
    }
    text.push_str("layout (location = 4) in vec4 atlas_xywh;\n");
    text.push_str("out vec4 frag_atlas_xywh;\nout float fog_z;\n");
    match wanted {
        Some(wanted) => {
            for semantic in wanted {
                let _ = writeln!(text, "out vec4 pass_{};", semantic.name());
            }
        },
        None => text.push_str(
            "out vec2 frag_tex_coord;\nout vec4 frag_blend;\nflat out vec4 frag_blend_flat;\nout vec3 frag_specular;\n",
        ),
    }
    text.push_str(&writer.registers());
    text.push_str("ivec4 a0 = ivec4(0);\n");
    let inputs: BTreeSet<usize> = shader.inputs.iter().map(|i| i.register).collect();
    for n in &inputs {
        let _ = writeln!(text, "vec4 v{} = vec4(0.0, 0.0, 0.0, 1.0);", n);
    }
    let nothing = "vec4(0.0, 0.0, 0.0, 1.0)";
    let new = shader.version.0 >= 3;
    if new {
        let outputs: BTreeSet<usize> = shader.outputs.iter().map(|o| o.register).collect();
        for n in &outputs {
            let _ = writeln!(text, "vec4 o{} = {};", n, nothing);
        }
    } else {
        let _ = writeln!(text, "vec4 o_position = {};\nfloat o_fog = 1.0;\nfloat o_size = 1.0;", nothing);
        let _ = writeln!(text, "vec4 o_colour0 = vec4(1.0);\nvec4 o_colour1 = vec4(0.0);");
        for n in 0..8 {
            let _ = writeln!(text, "vec4 o_texture{} = {};", n, nothing);
        }
    }
    text.push_str(&writer.body()?);

    text.push_str("void main() {\n");
    let attributes = shader.attributes();
    for input in &shader.inputs {
        if !attributes.iter().any(|(semantic, _)| *semantic == input.semantic) {
            continue
        }
        let name = format!("in_{}", input.semantic.name());
        let place = attributes.iter().find(|(semantic, _)| *semantic == input.semantic).map_or(0, |(_, place)| *place);
        let _ = writeln!(text, "    v{} = gm8p_input({}, {});", input.register, name, place);
        if input.semantic == Semantic::TEXCOORD {
            // The renderer's way to say there's no texture
            let _ = writeln!(text, "    if (isnan({}.x)) v{} = vec4(0.0, 0.0, 0.0, 1.0);", name, input.register);
        }
    }
    text.push_str("    shader_main();\n    frag_atlas_xywh = atlas_xywh;\n");

    // What a semantic is in the shader's outputs, if it gives it: the variable and the components
    let given = |semantic: Semantic| -> Vec<(String, u8)> {
        if new {
            return shader
                .outputs
                .iter()
                .filter(|o| o.semantic == semantic)
                .map(|o| (format!("o{}", o.register), if o.mask == 0 { 15 } else { o.mask }))
                .collect()
        }
        match semantic {
            Semantic::POSITION => vec![("o_position".into(), 15)],
            // Colours can't leave the range of a colour before version 3
            Semantic { usage: 10, index: 0 | 1 } => vec![(format!("clamp(o_colour{}, 0.0, 1.0)", semantic.index), 15)],
            Semantic { usage: 5, index: 0..=7 } => vec![(format!("o_texture{}", semantic.index), 15)],
            Semantic::FOG => vec![("vec4(o_fog)".into(), 15)],
            Semantic::POINT_SIZE => vec![("vec4(o_size)".into(), 15)],
            _ => Vec::new(),
        }
    };
    let written = |register: Register, number: usize| {
        shader.code.iter().filter_map(|i| i.destination.as_ref()).any(|d| d.register == register && d.number == number)
    };
    let put = |text: &mut String, target: &str, from: &[(String, u8)], otherwise: &str| match from {
        [(name, 15)] => {
            let _ = writeln!(text, "    {} = {};", target, name);
        },
        _ => {
            let _ = writeln!(text, "    {} = {};", target, otherwise);
            for (name, mask) in from {
                let mask = mask_text(*mask);
                let _ = writeln!(text, "    {}.{} = {}.{};", target, mask, name, mask);
            }
        },
    };

    text.push_str("    vec4 position;\n");
    put(&mut text, "position", &given(Semantic::POSITION), nothing);
    match wanted {
        Some(wanted) => {
            for &semantic in wanted {
                put(&mut text, &format!("pass_{}", semantic.name()), &given(semantic), nothing);
            }
        },
        None => {
            text.push_str("    vec4 colour, coordinates;\n");
            put(&mut text, "colour", &given(Semantic::COLOUR), "vec4(1.0)");
            put(&mut text, "coordinates", &given(Semantic::TEXCOORD), nothing);
            text.push_str(
                "    frag_blend = colour_blending ? clamp(colour, 0.0, 1.0) : vec4(1.0);\n    \
                 frag_blend_flat = vec4(1.0);\n    frag_specular = vec3(0.0);\n    \
                 frag_tex_coord = coordinates.xy;\n",
            );
        },
    }
    // What fog goes by, or how much of the colour it leaves if the shader works that out itself
    let fog = given(Semantic::FOG);
    let has_fog = if new { !fog.is_empty() } else { written(Register::RasterOut, 1) };
    let amount = match fog.first() {
        Some((name, mask)) if has_fog => {
            format!("clamp({}.{}, 0.0, 1.0)", name, mask_text(*mask).chars().next().unwrap_or('x'))
        },
        _ => "1.0".into(),
    };
    let _ = writeln!(text, "    fog_z = fog_mode == 2 ? {} : gm8p_fog(position, vec3(0.0));", amount);
    let size = given(Semantic::POINT_SIZE);
    let has_size = if new { !size.is_empty() } else { written(Register::RasterOut, 2) };
    match size.first() {
        Some((name, mask)) if has_size => {
            let component = mask_text(*mask).chars().next().unwrap_or('x');
            let _ = writeln!(text, "    gl_PointSize = {}.{};", name, component);
        },
        _ => text.push_str("    gl_PointSize = point_size.x;\n"),
    }
    text.push_str("    gl_PointSize = clamp(gl_PointSize, max(point_size.y, 1.0), max(point_size.z, 1.0));\n");
    // From Direct3D's picture to OpenGL's (see RenderState::update_matrix)
    text.push_str(
        "    gl_Position = vec4(position.x + clip_fix.x * position.w, clip_fix.y * position.w - position.y,\n        \
         position.z * clip_fix.z + clip_fix.w * position.w, position.w);\n}\n",
    );
    Ok(text)
}

/// GLSL for a pixel shader. It comes after direct3d.glsl and direct3d_pixel.glsl.
pub fn pixel_glsl(shader: &Shader) -> Result<String, String> {
    let mut writer = Writer::new(shader);
    let mut text = writer.uniforms();
    text.push_str("in vec4 frag_atlas_xywh;\nin float fog_z;\n");
    let wanted = shader.wanted();
    for semantic in &wanted {
        let _ = writeln!(text, "in vec4 pass_{};", semantic.name());
    }
    text.push_str("layout (location = 0) out vec4 out_colour;\n");
    for n in shader.colour_outputs.iter().filter(|n| (1..4).contains(*n)) {
        let _ = writeln!(text, "layout (location = {}) out vec4 out_colour{};", n, n);
    }
    text.push_str(&writer.registers());
    text.push_str("vec4 v_pos = vec4(0.0);\nvec4 v_face = vec4(0.0);\nfloat o_depth = 0.0;\n");
    let inputs: BTreeSet<usize> = shader.inputs.iter().map(|i| i.register).collect();
    for n in &inputs {
        let _ = writeln!(text, "vec4 v{} = vec4(0.0, 0.0, 0.0, 1.0);", n);
    }
    for n in &shader.textures {
        let _ = writeln!(text, "vec4 t{} = vec4(0.0, 0.0, 0.0, 1.0);", n);
    }
    // Shaders before 2.0 leave their result in r0
    let old = shader.version.0 < 2;
    let mut outputs = shader.colour_outputs.clone();
    outputs.insert(0);
    for n in &outputs {
        let _ = writeln!(text, "vec4 oC{} = vec4(0.0);", n);
    }
    if old && !shader.temps.contains(&0) {
        text.push_str("vec4 r0 = vec4(0.0);\n");
    }
    text.push_str(&writer.body()?);

    text.push_str("void main() {\n");
    // Everything is drawn upside down here, so this is a pixel's place in Direct3D
    if shader.uses_position {
        text.push_str("    v_pos = vec4(floor(gl_FragCoord.xy), 0.0, 1.0);\n");
    }
    if shader.uses_face {
        text.push_str("    v_face = vec4(gl_FrontFacing ? 1.0 : -1.0);\n");
    }
    for input in &shader.inputs {
        if !wanted.contains(&input.semantic) {
            continue
        }
        let mask = mask_text(if input.mask == 0 { 15 } else { input.mask });
        let _ = writeln!(text, "    v{}.{} = pass_{}.{};", input.register, mask, input.semantic.name(), mask);
    }
    for n in &shader.textures {
        let _ = writeln!(text, "    t{} = pass_TEXCOORD{};", n, n);
    }
    // A point drawn as a sprite has its own coordinates in place of the texture's
    let mut coordinates: Vec<String> = shader.textures.iter().map(|n| format!("t{}", n)).collect();
    coordinates.extend(
        shader.inputs.iter().filter(|i| i.semantic.usage == Semantic::TEXCOORD.usage).map(|i| format!("v{}", i.register)),
    );
    if !coordinates.is_empty() {
        text.push_str("    if (drawing_sprite_points) {\n");
        for name in coordinates {
            let _ = writeln!(text, "        {}.xy = vec2(gl_PointCoord.x, 1.0 - gl_PointCoord.y);", name);
        }
        text.push_str("    }\n");
    }
    text.push_str("    shader_main();\n");
    let _ = writeln!(text, "    vec4 colour = {};", if old { "r0" } else { "oC0" });
    if shader.takes_fog() {
        text.push_str("    colour.rgb = gm8p_fogged(colour.rgb, fog_z);\n");
    }
    text.push_str("    if (!gm8p_passes(colour.a)) discard;\n    out_colour = colour;\n");
    for n in shader.colour_outputs.iter().filter(|n| (1..4).contains(*n)) {
        let _ = writeln!(text, "    out_colour{} = oC{};", n, n);
    }
    if shader.writes_depth {
        // Depths go from 0 to 1 in Direct3D, which is the back half of OpenGL's range
        text.push_str("    gl_FragDepth = o_depth * 0.5 + 0.5;\n");
    }
    text.push_str("}\n");
    Ok(text)
}

/// What comes after vertex.glsl, whose `main` is then called `fixed_vertex`, to use it with a pixel shader that takes
/// `wanted`
pub fn fixed_vertex_glsl(wanted: &BTreeSet<Semantic>) -> String {
    let mut text = String::new();
    for semantic in wanted {
        let _ = writeln!(text, "out vec4 pass_{};", semantic.name());
    }
    text.push_str("void main() {\n    fixed_vertex();\n");
    for &semantic in wanted {
        let value = match semantic {
            Semantic::COLOUR => "clamp(frag_blend * frag_blend_flat, 0.0, 1.0)",
            Semantic { usage: 10, index: 1 } => "vec4(frag_specular, 0.0)",
            Semantic::TEXCOORD => "vec4(frag_tex_coord, 0.0, 1.0)",
            _ => "vec4(0.0, 0.0, 0.0, 1.0)",
        };
        let _ = writeln!(text, "    pass_{} = {};", semantic.name(), value);
    }
    text.push_str("}\n");
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A destination or source register: kind, number and the bits for its mask or swizzle
    fn register(kind: u32, number: u32, bits: u32) -> u32 {
        0x8000_0000 | (kind & 7) << 28 | (kind & 0x18) << 8 | number | bits << 16
    }

    fn bytes(tokens: &[u32]) -> Vec<u8> {
        tokens.iter().flat_map(|t| t.to_le_bytes()).collect()
    }

    fn comment(data: &[u8]) -> Vec<u32> {
        let mut data = data.to_vec();
        data.resize((data.len() + 3) / 4 * 4, 0);
        let mut tokens = vec![0xFFFE | ((data.len() / 4 + 1) as u32) << 16, CONSTANT_TABLE];
        tokens.extend(data.chunks_exact(4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])));
        tokens
    }

    /// `tint` in float register 0 with a value to start with, and a sampler in register 0
    fn table() -> Vec<u8> {
        let mut t = Vec::new();
        for x in [28u32, 0, 0xFFFF_0200, 2, 28, 0, 0] {
            t.extend(x.to_le_bytes());
        }
        let (names, defaults) = (28 + 40, 28 + 40 + 12);
        for (name, set, register, default) in [(names, 2u16, 0u16, defaults), (names + 5, 3, 0, 0)] {
            t.extend((name as u32).to_le_bytes());
            t.extend(set.to_le_bytes());
            t.extend(register.to_le_bytes());
            t.extend(1u16.to_le_bytes());
            t.extend(0u16.to_le_bytes());
            t.extend(0u32.to_le_bytes());
            t.extend((default as u32).to_le_bytes());
        }
        t.extend(b"tint\0smpl\0\0\0");
        for x in [0.5f32, 0.25, 1.0, 1.0] {
            t.extend(x.to_le_bytes());
        }
        t
    }

    fn pixel_shader() -> Vec<u8> {
        let mut tokens = vec![0xFFFF_0200];
        tokens.extend(comment(&table()));
        tokens.extend([
            // def c1, 2, 0, 0, 0
            0x0500_0051,
            register(2, 1, 15),
            2.0f32.to_bits(),
            0,
            0,
            0,
            // dcl t0.xy
            0x0200_001F,
            0x8000_0000,
            register(3, 0, 3),
            // dcl_2d s0
            0x0200_001F,
            0x9000_0000,
            register(10, 0, 15),
            // texld r0, t0, s0
            0x0300_0042,
            register(0, 0, 15),
            register(3, 0, 0xE4),
            register(10, 0, 0xE4),
            // mul_sat r0.xyz, r0, c0
            0x0300_0005,
            register(0, 0, 0x17),
            register(0, 0, 0xE4),
            register(2, 0, 0xE4),
            // mov oC0, r0
            0x0200_0001,
            register(8, 0, 15),
            register(0, 0, 0xE4),
            0xFFFF,
        ]);
        bytes(&tokens)
    }

    #[test]
    fn constants_are_read() {
        let code = pixel_shader();
        assert!(well_formed(&code));
        assert_eq!(stage_of(&code), Some(Stage::Pixel));
        let shader = Shader::parse(&code).unwrap();
        let tint = shader.constant("tint").unwrap();
        assert_eq!((tint.set, tint.register, tint.count), (RegisterSet::Float4, 0, 1));
        assert_eq!(tint.defaults, [0.5f32, 0.25, 1.0, 1.0].map(f32::to_bits));
        assert_eq!(shader.constant("smpl").unwrap().set, RegisterSet::Sampler);
        assert!(shader.constant("nothing").is_none());
        assert_eq!(shader.samplers, 1);
        assert_eq!(shader.wanted().into_iter().collect::<Vec<_>>(), [Semantic::TEXCOORD]);
    }

    #[test]
    fn pixel_shaders_are_translated() {
        let glsl = pixel_glsl(&Shader::parse(&pixel_shader()).unwrap()).unwrap();
        assert!(glsl.contains("r0 = gm8p_sample(ps0, frag_atlas_xywh, ps_mode[0], ps_border[0], (t0).xy);"), "{glsl}");
        assert!(glsl.contains("r0.xyz = (clamp((r0 * pf[0]), 0.0, 1.0)).xyz;"), "{glsl}");
        assert!(glsl.contains("oC0 = r0;"), "{glsl}");
        assert!(glsl.contains("t0 = pass_TEXCOORD0;"), "{glsl}");
    }

    #[test]
    fn vertex_shaders_are_translated() {
        let code = bytes(&[
            0xFFFE_0300,
            // dcl_position v0
            0x0200_001F,
            0x8000_0000,
            register(1, 0, 15),
            // dcl_texcoord3 v1
            0x0200_001F,
            0x8003_0005,
            register(1, 1, 15),
            // dcl_position o0
            0x0200_001F,
            0x8000_0000,
            register(6, 0, 15),
            // dcl_texcoord1 o1.zw
            0x0200_001F,
            0x8001_0005,
            register(6, 1, 12),
            // m4x4 o0, v0, c2
            0x0300_0014,
            register(6, 0, 15),
            register(1, 0, 0xE4),
            register(2, 2, 0xE4),
            // mov o1.zw, -v1.x
            0x0200_0001,
            register(6, 1, 12),
            register(1, 1, 0x00) | 1 << 24,
            0xFFFF,
        ]);
        let shader = Shader::parse(&code).unwrap();
        let third = Semantic { usage: 5, index: 3 };
        assert_eq!(shader.attributes(), [(Semantic::POSITION, 0), (third, 5)]);
        let first = Semantic { usage: 5, index: 1 };
        let glsl = vertex_glsl(&shader, Some(&[first, Semantic::COLOUR].into_iter().collect())).unwrap();
        assert!(glsl.contains("o0 = vec4(dot(v0, vf[2]), dot(v0, vf[3]), dot(v0, vf[4]), dot(v0, vf[5]));"), "{glsl}");
        assert!(glsl.contains("o1.zw = ((-v1.xxxx)).zw;"), "{glsl}");
        assert!(glsl.contains("pass_TEXCOORD1.zw = o1.zw;"), "{glsl}");
        assert!(glsl.contains("pass_COLOR0 = vec4(0.0, 0.0, 0.0, 1.0);"), "{glsl}");
    }

    #[test]
    fn broken_shaders_are_refused() {
        let code = pixel_shader();
        assert!(!well_formed(&code[..code.len() - 4]));
        assert!(!well_formed(&code[..code.len() - 2]));
        assert!(!well_formed(b"ps_3"));
        assert!(Shader::parse(&code[..code.len() - 4]).is_err());
        assert_eq!(stage_of(b"PNG\0"), None);
    }
}
