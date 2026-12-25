//! Takes the machine code of 32-bit x86 programs apart, one instruction at a time.
//!
//! What's here is what compilers make: everything of the 386 to the Pentium 4 (x87 and SSE2) that programs use, but no
//! MMX, segments (other than fs, for the thread's own block) or decimal arithmetic.

use crate::memory::Memory;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Op {
    /// Not an instruction this knows
    Bad,
    Nop,
    Mov,
    Lea,
    Push,
    Pop,
    /// add, or, adc, sbb, and, sub, xor, cmp by `kind`
    Alu,
    Test,
    Inc,
    Dec,
    Not,
    Neg,
    /// Multiplications with a result twice as wide, unsigned and signed
    MulWide,
    ImulWide,
    Div,
    Idiv,
    /// A signed multiplication with a result as wide as the numbers. With `Form::RmImm`, reg = rm * immediate.
    Imul,
    /// rol, ror, rcl, rcr, shl, shr, sal, sar by `kind`, with `Form::RmImm` by the immediate, or else by cl
    Shift,
    Shld,
    Shrd,
    /// `size` is what's read, and `kind` the size of what's written
    Movzx,
    Movsx,
    Setcc,
    Cmovcc,
    Jcc,
    Jmp,
    JmpTo,
    Call,
    CallTo,
    Ret,
    Leave,
    Enter,
    Xchg,
    Xadd,
    Cmpxchg,
    Cmpxchg8b,
    /// bt, bts, btr, btc by `kind`
    Bt,
    Bsf,
    Bsr,
    Bswap,
    /// al to ax, or ax to eax
    Cwde,
    /// ax to dx:ax, or eax to edx:eax
    Cdq,
    /// movs, cmps, stos, lods, scas by `kind` (4, 6, 10, 12, 14)
    Str,
    Pushad,
    Popad,
    Pushfd,
    Popfd,
    Lahf,
    Sahf,
    Clc,
    Stc,
    Cmc,
    Cld,
    Std,
    Jecxz,
    /// loopne, loope, loop by `kind`
    Loop,
    Cpuid,
    Rdtsc,
    LdMxcsr,
    StMxcsr,
    Fxsave,
    Fxrstor,
    /// al = 0xff if there's a carry, or else 0
    Salc,
    Xlat,
    Int3,
    /// `immediate` has the opcode's last three bits and the byte after it
    X87,
    /// `immediate` has the prefix (0 none, 1 66, 2 f3, 3 f2) and the byte after 0f
    Sse,
}

/// Where the two operands are, for the instructions that come in several forms
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Form {
    /// rm is the first one, which is changed, and reg the second
    RmReg,
    RegRm,
    RmImm,
}

#[derive(Clone, Copy, Debug)]
pub struct Instruction {
    pub op: Op,
    pub form: Form,
    /// 0, 1 or 2 for 8, 16 or 32 bits
    pub size: u8,
    pub kind: u8,
    /// The register operand
    pub reg: u8,
    /// The other operand, unless it's in memory
    pub rm: u8,
    pub memory: bool,
    /// The address in memory: two registers (8 is none), the second one shifted, and a number
    pub base: u8,
    pub index: u8,
    pub scale: u8,
    pub displacement: u32,
    /// Whether the address is in the thread's own block
    pub fs: bool,
    /// The prefix f3 (1) or f2 (2)
    pub repeat: u8,
    pub immediate: u32,
    /// The address of the next instruction
    pub next: u32,
}

pub const NO_REGISTER: u8 = 8;

impl Instruction {
    fn new() -> Self {
        Self {
            op: Op::Bad,
            form: Form::RmReg,
            size: 2,
            kind: 0,
            reg: 0,
            rm: 0,
            memory: false,
            base: NO_REGISTER,
            index: NO_REGISTER,
            scale: 0,
            displacement: 0,
            fs: false,
            repeat: 0,
            immediate: 0,
            next: 0,
        }
    }

    /// Whether the code after this isn't necessarily run after it
    pub fn ends_block(&self) -> bool {
        matches!(
            self.op,
            Op::Bad | Op::Jmp | Op::JmpTo | Op::Call | Op::CallTo | Op::Ret | Op::Int3
        )
    }
}

struct Reader<'a> {
    memory: &'a Memory,
    at: u32,
}

impl Reader<'_> {
    fn u8(&mut self) -> u8 {
        let value = self.memory.get(self.at);
        self.at = self.at.wrapping_add(1);
        value
    }

    fn u16(&mut self) -> u16 {
        let value = self.memory.get(self.at);
        self.at = self.at.wrapping_add(2);
        value
    }

    fn u32(&mut self) -> u32 {
        let value = self.memory.get(self.at);
        self.at = self.at.wrapping_add(4);
        value
    }

    /// A signed byte
    fn i8(&mut self) -> u32 {
        self.u8() as i8 as u32
    }

    /// A number of the operands' size
    fn number(&mut self, size: u8) -> u32 {
        match size {
            0 => self.i8(),
            1 => self.u16() as i16 as u32,
            _ => self.u32(),
        }
    }

    /// Where a relative jump leads
    fn target(&mut self, short: bool) -> u32 {
        let distance = if short { self.i8() } else { self.u32() };
        self.at.wrapping_add(distance)
    }

    /// The byte that says where the operands are, and the address that may follow it
    fn operands(&mut self, i: &mut Instruction) -> u8 {
        let byte = self.u8();
        let (mode, rm) = (byte >> 6, byte & 7);
        i.reg = byte >> 3 & 7;
        if mode == 3 {
            i.memory = false;
            i.rm = rm;
            return byte;
        }
        i.memory = true;
        if rm == 4 {
            let sib = self.u8();
            if sib >> 3 & 7 != 4 {
                i.index = sib >> 3 & 7;
                i.scale = sib >> 6;
            }
            if sib & 7 == 5 && mode == 0 {
                i.displacement = self.u32();
            } else {
                i.base = sib & 7;
            }
        } else if rm == 5 && mode == 0 {
            i.displacement = self.u32();
        } else {
            i.base = rm;
        }
        match mode {
            1 => i.displacement = i.displacement.wrapping_add(self.i8()),
            2 => i.displacement = i.displacement.wrapping_add(self.u32()),
            _ => (),
        }
        byte
    }
}

/// The instruction at an address. If there's no code, it's `Op::Bad`, and the memory has a fault.
pub fn decode(memory: &Memory, at: u32) -> Instruction {
    let mut i = Instruction::new();
    let mut r = Reader { memory, at };
    let opcode = loop {
        match r.u8() {
            // Other segments all mean the same, and lock means nothing with one processor
            0x26 | 0x2e | 0x36 | 0x3e | 0x65 | 0xf0 => (),
            0x64 => i.fs = true,
            0x66 => i.size = 1,
            0xf2 => i.repeat = 2,
            0xf3 => i.repeat = 1,
            opcode => break opcode,
        }
    };
    let wide = i.size;
    // Most instructions come in pairs, the first of which is for bytes
    let sized = |i: &mut Instruction| {
        if opcode & 1 == 0 {
            i.size = 0;
        }
    };
    match opcode {
        0x00..=0x3f if opcode & 7 < 6 => {
            i.op = Op::Alu;
            i.kind = opcode >> 3;
            sized(&mut i);
            if opcode & 7 < 4 {
                r.operands(&mut i);
                i.form = if opcode & 2 != 0 { Form::RegRm } else { Form::RmReg };
            } else {
                i.form = Form::RmImm;
                i.immediate = r.number(i.size);
            }
        },
        0x40..=0x47 => {
            i.op = Op::Inc;
            i.rm = opcode & 7;
        },
        0x48..=0x4f => {
            i.op = Op::Dec;
            i.rm = opcode & 7;
        },
        0x50..=0x57 => {
            i.op = Op::Push;
            i.rm = opcode & 7;
        },
        0x58..=0x5f => {
            i.op = Op::Pop;
            i.rm = opcode & 7;
        },
        0x60 => i.op = Op::Pushad,
        0x61 => i.op = Op::Popad,
        0x68 | 0x6a => {
            i.op = Op::Push;
            i.form = Form::RmImm;
            i.immediate = r.number(if opcode == 0x68 { wide } else { 0 });
        },
        0x69 | 0x6b => {
            r.operands(&mut i);
            i.op = Op::Imul;
            i.form = Form::RmImm;
            i.immediate = r.number(if opcode == 0x69 { wide } else { 0 });
        },
        0x70..=0x7f => {
            i.op = Op::Jcc;
            i.kind = opcode & 15;
            i.immediate = r.target(true);
        },
        0x80..=0x83 => {
            sized(&mut i);
            r.operands(&mut i);
            i.op = Op::Alu;
            i.kind = i.reg;
            i.form = Form::RmImm;
            i.immediate = r.number(if opcode == 0x81 { wide } else { 0 });
        },
        0x84 | 0x85 => {
            sized(&mut i);
            r.operands(&mut i);
            i.op = Op::Test;
        },
        0x86 | 0x87 => {
            sized(&mut i);
            r.operands(&mut i);
            i.op = Op::Xchg;
        },
        0x88..=0x8b => {
            sized(&mut i);
            r.operands(&mut i);
            i.op = Op::Mov;
            i.form = if opcode & 2 != 0 { Form::RegRm } else { Form::RmReg };
        },
        0x8c | 0x8e => {
            // Segment registers. Nothing depends on what's in them.
            r.operands(&mut i);
            i.op = Op::Nop;
        },
        0x8d => {
            r.operands(&mut i);
            i.op = if i.memory { Op::Lea } else { Op::Bad };
        },
        0x8f => {
            r.operands(&mut i);
            i.op = Op::Pop;
        },
        0x90 => i.op = Op::Nop,
        0x91..=0x97 => {
            i.op = Op::Xchg;
            i.rm = opcode & 7;
        },
        0x98 => i.op = Op::Cwde,
        0x99 => i.op = Op::Cdq,
        0x9b => i.op = Op::Nop,
        0x9c => i.op = Op::Pushfd,
        0x9d => i.op = Op::Popfd,
        0x9e => i.op = Op::Sahf,
        0x9f => i.op = Op::Lahf,
        0xa0..=0xa3 => {
            sized(&mut i);
            i.op = Op::Mov;
            i.memory = true;
            i.displacement = r.u32();
            i.form = if opcode < 0xa2 { Form::RegRm } else { Form::RmReg };
        },
        0xa4..=0xa7 | 0xaa..=0xaf => {
            sized(&mut i);
            i.op = Op::Str;
            i.kind = opcode & 0xe;
        },
        0xa8 | 0xa9 => {
            sized(&mut i);
            i.op = Op::Test;
            i.form = Form::RmImm;
            i.immediate = r.number(i.size);
        },
        0xb0..=0xbf => {
            i.op = Op::Mov;
            i.form = Form::RmImm;
            i.rm = opcode & 7;
            if opcode < 0xb8 {
                i.size = 0;
            }
            i.immediate = r.number(i.size);
        },
        0xc0 | 0xc1 | 0xd0..=0xd3 => {
            sized(&mut i);
            r.operands(&mut i);
            i.op = Op::Shift;
            i.kind = i.reg;
            if opcode < 0xd2 {
                i.form = Form::RmImm;
                i.immediate = if opcode < 0xd0 { r.u8().into() } else { 1 };
            }
        },
        0xc2 => {
            i.op = Op::Ret;
            i.immediate = r.u16().into();
        },
        0xc3 => i.op = Op::Ret,
        0xc6 | 0xc7 => {
            sized(&mut i);
            r.operands(&mut i);
            i.op = Op::Mov;
            i.form = Form::RmImm;
            i.immediate = r.number(i.size);
        },
        0xc8 => {
            i.op = Op::Enter;
            i.immediate = r.u16().into();
            i.kind = r.u8();
        },
        0xc9 => i.op = Op::Leave,
        0xcc => i.op = Op::Int3,
        0xd6 => i.op = Op::Salc,
        0xd7 => i.op = Op::Xlat,
        0xd8..=0xdf => {
            let byte = r.operands(&mut i);
            i.op = Op::X87;
            i.immediate = u32::from(opcode & 7) << 8 | u32::from(byte);
        },
        0xe0..=0xe2 => {
            i.op = Op::Loop;
            i.kind = opcode & 3;
            i.immediate = r.target(true);
        },
        0xe3 => {
            i.op = Op::Jecxz;
            i.immediate = r.target(true);
        },
        0xe8 => {
            i.op = Op::Call;
            i.immediate = r.target(false);
        },
        0xe9 | 0xeb => {
            i.op = Op::Jmp;
            i.immediate = r.target(opcode == 0xeb);
        },
        0xf5 => i.op = Op::Cmc,
        0xf6 | 0xf7 => {
            sized(&mut i);
            r.operands(&mut i);
            i.op = match i.reg {
                0 | 1 => Op::Test,
                2 => Op::Not,
                3 => Op::Neg,
                4 => Op::MulWide,
                5 => Op::ImulWide,
                6 => Op::Div,
                _ => Op::Idiv,
            };
            if i.op == Op::Test {
                i.form = Form::RmImm;
                i.immediate = r.number(i.size);
            }
        },
        0xf8 => i.op = Op::Clc,
        0xf9 => i.op = Op::Stc,
        0xfc => i.op = Op::Cld,
        0xfd => i.op = Op::Std,
        0xfe | 0xff => {
            sized(&mut i);
            r.operands(&mut i);
            i.op = match (opcode, i.reg) {
                (_, 0) => Op::Inc,
                (_, 1) => Op::Dec,
                (0xff, 2) => Op::CallTo,
                (0xff, 4) => Op::JmpTo,
                (0xff, 6) => Op::Push,
                _ => Op::Bad,
            };
        },
        0x0f => decode_second(&mut r, &mut i),
        _ => (),
    }
    i.next = r.at;
    i
}

/// The instructions with 0f before them
fn decode_second(r: &mut Reader, i: &mut Instruction) {
    let opcode = r.u8();
    let wide = i.size;
    let sized = |i: &mut Instruction| {
        if opcode & 1 == 0 {
            i.size = 0;
        }
    };
    match opcode {
        0x0b => (),
        // Hints about what to load soon, and longer ways of doing nothing
        0x0d | 0x18..=0x1f => {
            r.operands(i);
            i.op = Op::Nop;
        },
        0x31 => i.op = Op::Rdtsc,
        0x40..=0x4f => {
            r.operands(i);
            i.op = Op::Cmovcc;
            i.kind = opcode & 15;
        },
        0x77 => i.op = Op::Nop,
        0x80..=0x8f => {
            i.op = Op::Jcc;
            i.kind = opcode & 15;
            i.immediate = r.target(false);
        },
        0x90..=0x9f => {
            r.operands(i);
            i.op = Op::Setcc;
            i.kind = opcode & 15;
            i.size = 0;
        },
        0xa2 => i.op = Op::Cpuid,
        0xa3 | 0xab | 0xb3 | 0xbb => {
            r.operands(i);
            i.op = Op::Bt;
            i.kind = opcode >> 3 & 3;
        },
        0xba => {
            r.operands(i);
            i.op = if i.reg >= 4 { Op::Bt } else { Op::Bad };
            i.kind = i.reg & 3;
            i.form = Form::RmImm;
            i.immediate = r.u8().into();
        },
        0xa4 | 0xa5 | 0xac | 0xad => {
            r.operands(i);
            i.op = if opcode < 0xa8 { Op::Shld } else { Op::Shrd };
            if opcode & 1 == 0 {
                i.form = Form::RmImm;
                i.immediate = r.u8().into();
            }
        },
        0xae => {
            r.operands(i);
            i.op = match i.reg {
                0 if i.memory => Op::Fxsave,
                1 if i.memory => Op::Fxrstor,
                2 if i.memory => Op::LdMxcsr,
                3 if i.memory => Op::StMxcsr,
                // Fences, and clflush
                5..=7 => Op::Nop,
                _ => Op::Bad,
            };
        },
        0xaf => {
            r.operands(i);
            i.op = Op::Imul;
        },
        0xb0 | 0xb1 => {
            sized(i);
            r.operands(i);
            i.op = Op::Cmpxchg;
        },
        0xc0 | 0xc1 => {
            sized(i);
            r.operands(i);
            i.op = Op::Xadd;
        },
        0xb6 | 0xb7 | 0xbe | 0xbf => {
            r.operands(i);
            i.op = if opcode < 0xb8 { Op::Movzx } else { Op::Movsx };
            i.kind = wide;
            i.size = opcode & 1;
        },
        0xbc | 0xbd => {
            r.operands(i);
            i.op = if opcode == 0xbc { Op::Bsf } else { Op::Bsr };
        },
        0xc7 => {
            r.operands(i);
            i.op = if i.reg == 1 && i.memory { Op::Cmpxchg8b } else { Op::Bad };
        },
        0xc8..=0xcf => {
            i.op = Op::Bswap;
            i.rm = opcode & 7;
        },
        0x10..=0x17 | 0x28..=0x2f | 0x50..=0x76 | 0x7c..=0x7f | 0xc2..=0xc6 | 0xd0..=0xfe => {
            r.operands(i);
            i.op = Op::Sse;
            let prefix = match i.repeat {
                1 => 2,
                2 => 3,
                _ => u32::from(wide == 1),
            };
            i.immediate = prefix << 8 | u32::from(opcode);
            if matches!(opcode, 0x70..=0x73 | 0xc2 | 0xc4..=0xc6) {
                i.kind = r.u8();
            }
        },
        _ => (),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decoded(code: &[u8]) -> Instruction {
        let mut memory = Memory::new();
        memory.write(0x2_0000, code);
        let i = decode(&memory, 0x2_0000);
        assert_eq!(i.next, 0x2_0000 + code.len() as u32, "{:02x?} is {:?}", code, i);
        i
    }

    #[test]
    fn lengths_and_operands() {
        // mov eax, [ebx+esi*4+0x12345678]
        let i = decoded(&[0x8b, 0x84, 0xb3, 0x78, 0x56, 0x34, 0x12]);
        assert_eq!((i.op, i.form, i.reg, i.memory), (Op::Mov, Form::RegRm, 0, true));
        assert_eq!((i.base, i.index, i.scale, i.displacement), (3, 6, 2, 0x1234_5678));
        // mov word ptr [esp-4], 0x1234
        let i = decoded(&[0x66, 0xc7, 0x44, 0x24, 0xfc, 0x34, 0x12]);
        assert_eq!((i.op, i.size, i.base, i.index), (Op::Mov, 1, 4, NO_REGISTER));
        assert_eq!((i.displacement, i.immediate), (-4i32 as u32, 0x1234));
        // mov eax, fs:[0]
        let i = decoded(&[0x64, 0xa1, 0, 0, 0, 0]);
        assert_eq!((i.op, i.fs, i.base, i.displacement), (Op::Mov, true, NO_REGISTER, 0));
        // cmp dword ptr [0x500000+ecx*8], -1
        let i = decoded(&[0x83, 0x3c, 0xcd, 0, 0, 0x50, 0, 0xff]);
        assert_eq!((i.op, i.kind, i.immediate, i.index, i.scale), (Op::Alu, 7, u32::MAX, 1, 3));
        // jne, near
        let i = decoded(&[0x0f, 0x85, 0xfa, 0xff, 0xff, 0xff]);
        assert_eq!((i.op, i.kind, i.immediate), (Op::Jcc, 5, 0x2_0000));
        // cvttsd2si eax, xmm1
        let i = decoded(&[0xf2, 0x0f, 0x2c, 0xc1]);
        assert_eq!((i.op, i.immediate, i.reg, i.rm), (Op::Sse, 0x32c, 0, 1));
        // fstp qword ptr [ebp-8]
        let i = decoded(&[0xdd, 0x5d, 0xf8]);
        assert_eq!((i.op, i.immediate >> 8, i.reg), (Op::X87, 5, 3));
        // movzx eax, byte ptr [ecx]
        let i = decoded(&[0x0f, 0xb6, 0x01]);
        assert_eq!((i.op, i.size, i.kind), (Op::Movzx, 0, 2));
        // enter 8, 0
        assert_eq!(decoded(&[0xc8, 8, 0, 0]).op, Op::Enter);
    }
}
