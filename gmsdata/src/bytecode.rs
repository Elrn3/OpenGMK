//! GameMaker: Studio's bytecode, versions 15 and 16 (GameMaker: Studio 1.4).
//!
//! Code is a list of 32-bit words. The top byte of an instruction's first word is its opcode; below that are two
//! 4-bit data types and a signed 16-bit value (an instance type, an argument count, a small constant, ...).
//! Some instructions are followed by operand words: a constant, or a variable or function reference. Branches keep a
//! signed 23-bit offset, counted in words, in their low bits.
//!
//! In the data file, variable and function references form chains through the code (each reference holds the
//! distance to the next one). The reader replaces them with indices into [`GmsData::variables`] and
//! [`GmsData::functions`], keeping a variable reference's top five bits, which say what kind of access it is.
//!
//! [`GmsData::variables`]: crate::GmsData::variables
//! [`GmsData::functions`]: crate::GmsData::functions

use crate::{Code, GmsData};
use std::fmt::Write;

/// Opcodes
pub mod op {
    pub const CONV: u8 = 0x07;
    pub const MUL: u8 = 0x08;
    pub const DIV: u8 = 0x09;
    pub const REM: u8 = 0x0A;
    pub const MOD: u8 = 0x0B;
    pub const ADD: u8 = 0x0C;
    pub const SUB: u8 = 0x0D;
    pub const AND: u8 = 0x0E;
    pub const OR: u8 = 0x0F;
    pub const XOR: u8 = 0x10;
    pub const NEG: u8 = 0x11;
    pub const NOT: u8 = 0x12;
    pub const SHL: u8 = 0x13;
    pub const SHR: u8 = 0x14;
    pub const CMP: u8 = 0x15;
    pub const POP: u8 = 0x45;
    pub const PUSHI: u8 = 0x84;
    pub const DUP: u8 = 0x86;
    pub const RET: u8 = 0x9C;
    pub const EXIT: u8 = 0x9D;
    pub const POPZ: u8 = 0x9E;
    pub const B: u8 = 0xB6;
    pub const BT: u8 = 0xB7;
    pub const BF: u8 = 0xB8;
    pub const PUSHENV: u8 = 0xBA;
    pub const POPENV: u8 = 0xBB;
    pub const PUSH: u8 = 0xC0;
    pub const PUSHLOC: u8 = 0xC1;
    pub const PUSHGLB: u8 = 0xC2;
    pub const PUSHBLTN: u8 = 0xC3;
    pub const CALL: u8 = 0xD9;
    pub const BREAK: u8 = 0xFF;
}

/// Data types, as kept in an instruction's type fields
pub mod data_type {
    pub const DOUBLE: u8 = 0;
    pub const FLOAT: u8 = 1;
    pub const INT32: u8 = 2;
    pub const INT64: u8 = 3;
    pub const BOOLEAN: u8 = 4;
    pub const VARIABLE: u8 = 5;
    pub const STRING: u8 = 6;
    pub const INSTANCE: u8 = 7;
    pub const INT16: u8 = 15;
}

/// Comparison kinds, kept in bits 8 to 15 of a `cmp` instruction
pub mod cmp {
    pub const LT: u8 = 1;
    pub const LE: u8 = 2;
    pub const EQ: u8 = 3;
    pub const NE: u8 = 4;
    pub const GE: u8 = 5;
    pub const GT: u8 = 6;
}

/// Kinds of variable access, kept in the top bits of a variable reference
pub mod access {
    /// An array element: the index and then the instance are taken from the stack
    pub const ARRAY: u32 = 0x00;
    /// The instance is taken from the stack
    pub const STACK_TOP: u32 = 0x80;
    /// The instance is the instruction's instance type
    pub const NORMAL: u32 = 0xA0;
}

/// Instance types, as kept in the low 16 bits of variable instructions
pub mod instance {
    pub const SELF: i16 = -1;
    pub const OTHER: i16 = -2;
    pub const ALL: i16 = -3;
    pub const NOONE: i16 = -4;
    pub const GLOBAL: i16 = -5;
    pub const BUILTIN: i16 = -6;
    pub const LOCAL: i16 = -7;
    pub const STACK_TOP: i16 = -9;
}

/// The low bits of a `popenv` that leaves a `with` early (`break` or `exit` inside it)
pub const POPENV_EXIT: u32 = 0xF0_0000;

pub fn opcode(word: u32) -> u8 {
    (word >> 24) as u8
}

pub fn type1(word: u32) -> u8 {
    ((word >> 16) & 0xF) as u8
}

pub fn type2(word: u32) -> u8 {
    ((word >> 20) & 0xF) as u8
}

/// The signed 16-bit value in an instruction's low bits
pub fn short(word: u32) -> i16 {
    word as u16 as i16
}

/// A branch's offset, in words, from the branch itself
pub fn branch_offset(word: u32) -> i32 {
    ((word << 9) as i32) >> 9
}

/// The index part of a resolved variable or function reference
pub fn reference_index(reference: u32) -> usize {
    (reference & 0x07FF_FFFF) as usize
}

/// The kind of access of a resolved variable reference (see [`access`])
pub fn reference_access(reference: u32) -> u32 {
    (reference >> 24) & 0xF8
}

/// How many words the instruction starting with `word` takes up, operands included
pub fn length(word: u32) -> usize {
    match opcode(word) {
        op::PUSH => match type1(word) {
            data_type::DOUBLE | data_type::INT64 => 3,
            data_type::INT16 => 1,
            _ => 2,
        },
        op::POP | op::PUSHLOC | op::PUSHGLB | op::PUSHBLTN | op::CALL => 2,
        _ => 1,
    }
}

fn type_char(t: u8) -> char {
    match t {
        data_type::DOUBLE => 'd',
        data_type::FLOAT => 'f',
        data_type::INT32 => 'i',
        data_type::INT64 => 'l',
        data_type::BOOLEAN => 'b',
        data_type::VARIABLE => 'v',
        data_type::STRING => 's',
        data_type::INSTANCE => 'I',
        data_type::INT16 => 'e',
        _ => '?',
    }
}

fn instance_name(data: &GmsData, inst: i16) -> String {
    match inst {
        instance::SELF => "self".into(),
        instance::OTHER => "other".into(),
        instance::ALL => "all".into(),
        instance::NOONE => "noone".into(),
        instance::GLOBAL => "global".into(),
        instance::BUILTIN => "builtin".into(),
        instance::LOCAL => "local".into(),
        instance::STACK_TOP => "stacktop".into(),
        n if n >= 0 => match data.objects.get(n as usize) {
            Some(Some(object)) => object.name.clone(),
            _ => format!("({})", n),
        },
        n => format!("({})", n),
    }
}

fn variable_text(data: &GmsData, inst: i16, reference: u32) -> String {
    let name = data.variables.get(reference_index(reference)).map_or("?", |v| v.name.as_str());
    let kind = match reference_access(reference) {
        access::ARRAY => "[array]",
        access::STACK_TOP => "[stacktop]",
        access::NORMAL => "",
        _ => "[?]",
    };
    format!("{}{}.{}", kind, instance_name(data, inst), name)
}

/// A readable listing of a piece of code, for development
pub fn disassemble(data: &GmsData, code: &Code) -> String {
    let words = &code.words;
    let mut out = String::new();
    let mut i = 0;
    while i < words.len() {
        let word = words[i];
        let operand = |k: usize| words.get(i + k).copied().unwrap_or(0);
        let types = format!("{}.{}", type_char(type1(word)), type_char(type2(word)));
        let text = match opcode(word) {
            op::CONV => format!("conv.{}", types),
            op::MUL => format!("mul.{}", types),
            op::DIV => format!("div.{}", types),
            op::REM => format!("rem.{}", types),
            op::MOD => format!("mod.{}", types),
            op::ADD => format!("add.{}", types),
            op::SUB => format!("sub.{}", types),
            op::AND => format!("and.{}", types),
            op::OR => format!("or.{}", types),
            op::XOR => format!("xor.{}", types),
            op::NEG => format!("neg.{}", type_char(type1(word))),
            op::NOT => format!("not.{}", type_char(type1(word))),
            op::SHL => format!("shl.{}", types),
            op::SHR => format!("shr.{}", types),
            op::CMP => {
                let kind = match ((word >> 8) & 0xFF) as u8 {
                    cmp::LT => "lt",
                    cmp::LE => "le",
                    cmp::EQ => "eq",
                    cmp::NE => "ne",
                    cmp::GE => "ge",
                    cmp::GT => "gt",
                    _ => "?",
                };
                format!("cmp.{}.{}", types, kind)
            },
            op::POP => format!("pop.{} {}", types, variable_text(data, short(word), operand(1))),
            op::PUSHI => format!("pushi.e {}", short(word)),
            op::DUP => format!("dup.{} {}", type_char(type1(word)), short(word)),
            op::RET => format!("ret.{}", type_char(type1(word))),
            op::EXIT => format!("exit.{}", type_char(type1(word))),
            op::POPZ => format!("popz.{}", type_char(type1(word))),
            op::B | op::BT | op::BF | op::PUSHENV => {
                let name = match opcode(word) {
                    op::B => "b",
                    op::BT => "bt",
                    op::BF => "bf",
                    _ => "pushenv",
                };
                format!("{} {}", name, i as i64 + i64::from(branch_offset(word)))
            },
            op::POPENV if word & 0xFF_FFFF == POPENV_EXIT => "popenv exit".into(),
            op::POPENV => format!("popenv {}", i as i64 + i64::from(branch_offset(word))),
            op::PUSH | op::PUSHLOC | op::PUSHGLB | op::PUSHBLTN => {
                let name = match opcode(word) {
                    op::PUSH => "push",
                    op::PUSHLOC => "pushloc",
                    op::PUSHGLB => "pushglb",
                    _ => "pushbltn",
                };
                let value = match type1(word) {
                    data_type::DOUBLE => {
                        let bits = u64::from(operand(1)) | (u64::from(operand(2)) << 32);
                        format!("{}", f64::from_bits(bits))
                    },
                    data_type::FLOAT => format!("{}", f32::from_bits(operand(1))),
                    data_type::INT32 => format!("{}", operand(1) as i32),
                    data_type::INT64 => format!("{}", (u64::from(operand(1)) | (u64::from(operand(2)) << 32)) as i64),
                    data_type::BOOLEAN => format!("{}", operand(1) != 0),
                    data_type::STRING => match data.strings.get(operand(1) as usize) {
                        Some(s) => {
                            let s = String::from_utf8_lossy(s);
                            let short: String = s.chars().take(60).collect();
                            format!("{:?}{}", short, if short.len() < s.len() { "..." } else { "" })
                        },
                        None => format!("string #{}", operand(1)),
                    },
                    data_type::VARIABLE => variable_text(data, short(word), operand(1)),
                    data_type::INT16 => format!("{}", short(word)),
                    _ => format!("? {:#x}", operand(1)),
                };
                format!("{}.{} {}", name, type_char(type1(word)), value)
            },
            op::CALL => {
                let name = data.functions.get(reference_index(operand(1))).map_or("?", |f| f.name.as_str());
                format!("call.{} {}({})", type_char(type1(word)), name, short(word))
            },
            op::BREAK => format!("break.{} {}", type_char(type1(word)), short(word)),
            _ => format!("??? {:#010x}", word),
        };
        let _ = writeln!(out, "{:5}  {}", i, text);
        i += length(word);
    }
    out
}
