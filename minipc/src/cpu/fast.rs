//! The way that most code is run.
//!
//! The first time that the program jumps somewhere, the instructions from there on are turned into short records, up to
//! the next call or return. Going from one record to the next is much less work than reading the machine code again,
//! and some things are found out only once: which instructions can be done together, where jumps lead, and whether
//! anything looks at the flags that an instruction sets.

use super::{
    decode::{decode, Form, Instruction, Op, NO_REGISTER},
    float80::Mode,
    fpu::Number,
    sse::{nan_of, to_i32},
    Cpu, Fault, Flow, Stop, EBP, ECX, ESP, FS, OUTSIDE,
};

/// What a record does.
///
/// R at the end of a name is a register, M something in memory and N a number that's in the instruction; the first one
/// is the one that's changed. P is memory with only one register in its address, which is a little faster. Operands
/// have 32 bits if nothing else is said.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
enum Do {
    /// An instruction for `Cpu::step`
    Slow,
    Nop,
    MovRR,
    MovRN,
    MovRP,
    MovRM,
    MovPR,
    MovMR,
    MovPN,
    MovMN,
    LeaP,
    LeaM,
    PushR,
    PushN,
    PushP,
    PushM,
    PopR,
    Leave,
    Jump,
    JumpR,
    JumpM,
    /// A jump if a condition holds, by the flags
    JumpIf,
    Call,
    CallR,
    CallM,
    Return,

    // Smaller numbers. For registers of 8 bits, `kind` has how far they have to be shifted (the lower four bits for the
    // first one, and the others for the second one).
    Mov8RR,
    Mov8RN,
    Mov8RM,
    Mov8MR,
    Mov8MN,
    Mov16RR,
    Mov16RN,
    Mov16RM,
    Mov16MR,
    Mov16MN,
    Zero8RR,
    Zero8RP,
    Zero8RM,
    Zero16RR,
    Zero16RM,
    Sign8RR,
    Sign8RM,
    Sign16RR,
    Sign16RM,

    // Calculations whose flags nobody looks at
    AddRR,
    AddRN,
    AddRM,
    AddMR,
    AddMN,
    SubRR,
    SubRM,
    SubMR,
    AndRR,
    AndRN,
    AndRM,
    OrRR,
    OrRN,
    OrRM,
    XorRR,
    XorRN,
    XorRM,
    ShlRN,
    ShrRN,
    SarRN,
    ShlRC,
    ShrRC,
    SarRC,
    NotR,
    NegR,
    MulRR,
    MulRM,
    MulRRN,
    MulRMN,
    And8RN,
    Or8RN,

    // The same with the flags. The kind is that of `Context::alu`.
    AluRR,
    AluRN,
    AluRM,
    AluMR,
    AluMN,
    Alu8RR,
    Alu8RN,
    Alu8RM,
    Alu8MR,
    Alu8MN,
    /// Comparisons and tests (and without a result)
    CmpRR,
    CmpRN,
    CmpRM,
    CmpMR,
    CmpMN,
    TestRR,
    TestRN,
    TestMN,
    TestMR,
    Test8RR,
    Test8RN,
    Test8MN,
    Test8MR,
    /// 16 bits. `NO_RESULT` in the kind says that it's only a comparison or test.
    Alu16RR,
    Alu16RN,
    Alu16RM,
    Alu16MR,
    Alu16MN,
    /// By 1, up or down. For registers of any size, which is in `a`.
    IncR,
    IncM,
    NegFlagsR,
    /// Shifts and rotations of any kind, of registers of any size, which is in `a`
    ShiftRN,
    ShiftRC,
    ShldRC,
    ShrdRC,
    /// edx and eax get the product of eax and another number
    MulWideR,
    MulWideM,
    ImulWideR,
    ImulWideM,
    DivR,
    IdivR,
    Lahf,
    Xchg,

    // Comparisons with the jump that comes after them, if the numbers are equal (or not)
    EqualRR,
    EqualRN,
    EqualRM,
    EqualMR,
    EqualMN,
    Equal8RR,
    Equal8RN,
    Equal8RM,
    Equal8MR,
    Equal8MN,
    ZeroRR,
    ZeroRN,
    ZeroMN,
    Zero8AndRR,
    Zero8AndRN,
    Zero8AndMN,
    // Or by any other condition
    OrderRR,
    OrderRN,
    OrderRM,
    OrderMR,
    OrderMN,
    Order8RR,
    Order8RN,
    Order8RM,
    Order8MR,
    Order8MN,
    OrderAndRR,
    OrderAndRN,
    OrderAndMN,
    Order8AndRR,
    Order8AndRN,
    Order8AndMN,

    Set8R,
    MovIfRR,
    MovIfRM,
    /// The sign of eax to edx
    Cdq,

    // SSE: numbers of 32 bits (S) and 64 (D), and whole registers (X)
    LoadS,
    StoreS,
    LoadD,
    StoreD,
    LoadLowD,
    LoadHighD,
    /// These leave the rest of the register as it is
    MovLowS,
    MovLowD,
    MovX,
    ZeroX,
    LoadX,
    StoreX,
    AddSR,
    AddSM,
    SubSR,
    SubSM,
    MulSR,
    MulSM,
    DivSR,
    DivSM,
    AddDR,
    AddDM,
    SubDR,
    SubDM,
    MulDR,
    MulDM,
    DivDR,
    DivDM,
    /// Two numbers at once
    AddXDR,
    AddXDM,
    SubXDR,
    SubXDM,
    MulXDR,
    MulXDM,
    AndXR,
    AndXM,
    XorXR,
    XorXM,
    /// The lower or upper halves of two registers together in one
    LowHalves,
    HighHalves,
    /// 16 bits from a register's middle
    Extract16,
    CmpSR,
    CmpSM,
    CmpDR,
    CmpDM,
    SToDR,
    SToDM,
    DToSR,
    /// Both numbers of 32 bits to 64, and back
    SToDX,
    DToSX,
    IntToSR,
    IntToSM,
    IntToDR,
    IntToDM,
    SToIntR,
    SToIntM,
    DToIntR,
    DToIntM,
    /// To the nearest one
    DToNearIntR,

    // x87
    Fld32,
    Fld64,
    Fild,
    Fst32,
    Fst64,
    Fstp32,
    Fstp64,
    Fistp32,
    FldR,
    Fxch,
    /// Calculations with the number on top. (`a` is the kind.)
    FcalcM32,
    FcalcM64,
    FcalcR,
    /// The other register gets the result, and P takes the top off
    FcalcToR,
    FcalcToRP,
    Fldcw,
    Fstcw,
}

#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub(super) struct Record {
    what: Do,
    a: u8,
    b: u8,
    base: u8,
    index: u8,
    scale: u8,
    kind: u8,
    /// How many instructions there are from the first record of this piece of code to the end of this one
    count: u8,
    displacement: u32,
    immediate: u32,
    /// Where a jump leads: an address, or the number of a record with `LINKED`
    link: u32,
}

const LINKED: u32 = 1 << 31;
/// The bit of `kind` that says that a comparison with a jump has to set the flags as well
const FLAGS: u8 = 0x80;
/// The bit of `kind` that says that a calculation has no result besides the flags
const NO_RESULT: u8 = 0x80;
/// The most instructions that a piece of code has
pub(super) const LONGEST: u32 = 250;

/// For each 64 KB of the program's memory: which record the code at each address there starts with, or 0
type Places = [u32; 0x1_0000];

pub(super) struct Code {
    /// The first one isn't used
    records: Vec<Record>,
    /// The address that each record's instruction is at
    origins: Vec<u32>,
    /// The instructions of `Do::Slow`
    slow: Vec<Instruction>,
    places: Vec<Box<Places>>,
    /// Pointers to `places` by the upper half of an address. Where there's none yet, they lead to the first one, which
    /// is empty.
    tables: Box<[*const Places; 0x1_0000]>,
    has_table: Box<[u16; 0x1_0000]>,
    /// The instructions that were read last, by the lowest bits of their addresses
    recent: Vec<(u32, Instruction)>,
}

const RECENT: usize = 1 << 12;

fn boxed<T: Copy, const N: usize>(value: T) -> Box<[T; N]> {
    vec![value; N].into_boxed_slice().try_into().unwrap_or_else(|_| unreachable!())
}

impl Code {
    pub(super) fn new() -> Self {
        let empty: Box<Places> = boxed(0);
        let nop = Record {
            what: Do::Nop,
            a: 0,
            b: 0,
            base: NO_REGISTER,
            index: NO_REGISTER,
            scale: 0,
            kind: 0,
            count: 0,
            displacement: 0,
            immediate: 0,
            link: 0,
        };
        Self {
            records: vec![nop],
            origins: vec![0],
            slow: Vec::new(),
            tables: boxed(&*empty as *const Places),
            has_table: boxed(0),
            places: vec![empty],
            recent: Vec::new(),
        }
    }

    fn place(&self, address: u32) -> u32 {
        self.places[usize::from(self.has_table[(address >> 16) as usize])][(address & 0xffff) as usize]
    }

    fn set_place(&mut self, address: u32, record: u32) {
        let upper = (address >> 16) as usize;
        if self.has_table[upper] == 0 {
            self.has_table[upper] = self.places.len() as u16;
            self.places.push(boxed(0));
            self.tables[upper] = &**self.places.last().unwrap();
        }
        self.places[usize::from(self.has_table[upper])][(address & 0xffff) as usize] = record;
    }
}

const CARRY: u8 = 1;
const OVERFLOW: u8 = 2;
const ZERO: u8 = 4;
const SIGN: u8 = 8;
const PARITY: u8 = 16;
const ALL: u8 = 31;

/// The flags that an instruction looks at
fn flags_read(i: &Instruction) -> u8 {
    match i.op {
        Op::Jcc | Op::Setcc | Op::Cmovcc => match i.kind >> 1 {
            0 => OVERFLOW,
            1 => CARRY,
            2 => ZERO,
            3 => CARRY | ZERO,
            4 => SIGN,
            5 => PARITY,
            6 => SIGN | OVERFLOW,
            _ => ZERO | SIGN | OVERFLOW,
        },
        Op::Alu | Op::Shift if matches!(i.kind, 2 | 3) => CARRY,
        Op::Salc | Op::Cmc => CARRY,
        Op::Loop if i.kind < 2 => ZERO,
        Op::Lahf | Op::Pushfd | Op::Sahf | Op::Bad | Op::Int3 => ALL,
        // fcmov
        Op::X87 if matches!(i.immediate >> 8, 2 | 3) && !i.memory => CARRY | ZERO | PARITY,
        _ => 0,
    }
}

/// The flags that an instruction sets in any case
fn flags_set(i: &Instruction) -> u8 {
    match i.op {
        Op::Alu | Op::Test | Op::Neg | Op::Xadd | Op::Cmpxchg | Op::Popfd => ALL,
        Op::Inc | Op::Dec => ALL & !CARRY,
        Op::Shift | Op::Shld | Op::Shrd if i.form != Form::RmImm || i.immediate & 31 == 0 => 0,
        Op::Shift if i.kind < 4 => CARRY | OVERFLOW,
        Op::Shift => ALL,
        Op::Shld | Op::Shrd if i.size == 2 => ALL,
        Op::MulWide | Op::ImulWide | Op::Imul => CARRY | OVERFLOW,
        Op::Bt | Op::Clc | Op::Stc => CARRY,
        Op::Bsf | Op::Bsr | Op::Cmpxchg8b => ZERO,
        Op::Sse if matches!(i.immediate & 0xff, 0x2e | 0x2f) => ALL,
        // fcomi and its relatives
        Op::X87 if matches!(i.immediate >> 8, 3 | 7) && !i.memory && matches!(i.immediate >> 3 & 7, 5 | 6) => ALL,
        _ => 0,
    }
}

/// Which outcomes of a comparison each condition holds for. An outcome is made of four bits: below, equal, less (with
/// signs), and whether the difference is negative.
static HOLDS: [u16; 16] = {
    let mut table = [0; 16];
    let mut outcome = 0;
    while outcome < 16 {
        let (below, equal, less, negative) =
            (outcome & 1 != 0, outcome & 2 != 0, outcome & 4 != 0, outcome & 8 != 0);
        let holds = [false, below, equal, below || equal, negative, false, less, less || equal];
        let mut kind = 0;
        while kind < 16 {
            if holds[kind >> 1] != (kind & 1 != 0) {
                table[kind] |= 1 << outcome;
            }
            kind += 1;
        }
        outcome += 1;
    }
    table
};

/// Whether a condition holds after comparing these. (Not for overflow and parity.)
#[inline(always)]
fn holds(kind: u8, a: u32, b: u32) -> bool {
    let outcome = u32::from(a < b)
        | u32::from(a == b) << 1
        | u32::from((a as i32) < b as i32) << 2
        | (a.wrapping_sub(b) >> 31) << 3;
    HOLDS[usize::from(kind & 15)] >> outcome & 1 != 0
}

/// For registers of 8 bits: the one it's part of, and how far up
fn part(register: u8) -> (u8, u8) {
    (register & 3, (register >> 2) * 8)
}

impl Cpu {
    /// The instruction at an address
    fn read(&mut self, address: u32) -> Instruction {
        let code = &mut self.code;
        if code.recent.is_empty() {
            // (A program's code is never at address 1)
            code.recent = vec![(1, decode(&self.memory, 1)); RECENT];
        }
        let slot = &mut code.recent[address as usize % RECENT];
        if slot.0 != address {
            *slot = (address, decode(&self.memory, address));
        }
        slot.1
    }

    /// Whether these flags are set again before anything looks at them, from an address on. If that isn't found out in
    /// this many steps, it's assumed that something does look.
    fn unread(&mut self, mut at: u32, mut flags: u8, steps: &mut u32) -> bool {
        let mut called = false;
        while *steps > 0 {
            *steps -= 1;
            let i = self.read(at);
            if flags_read(&i) & flags != 0 {
                return false
            }
            flags &= !flags_set(&i);
            if flags == 0 {
                return true
            }
            match i.op {
                Op::Jcc | Op::Jecxz | Op::Loop if !self.unread(i.immediate, flags, steps) => return false,
                Op::Jmp => {
                    at = i.immediate;
                    continue
                },
                Op::Call => {
                    at = i.immediate;
                    called = true;
                    continue
                },
                // Functions expect nothing from the flags. (But some of the runtime library's own give a result there.)
                Op::CallTo => return true,
                Op::JmpTo => return called,
                Op::Ret => return false,
                _ => at = i.next,
            }
        }
        false
    }

    fn all_unread(&mut self, at: u32) -> bool {
        self.unread(at, ALL, &mut 24)
    }

    /// The record that the code at an address starts with
    fn place(&mut self, address: u32) -> u32 {
        match self.code.place(address) {
            0 => self.translate(address),
            place => place,
        }
    }

    #[cold]
    #[inline(never)]
    fn translate(&mut self, start: u32) -> u32 {
        let first = self.code.records.len() as u32;
        self.code.set_place(start, first);
        let mut at = start;
        let mut count = 0;
        loop {
            let i = self.read(at);
            count += 1;
            let mut next = i.next;
            let mut ends = i.ends_block();
            let record = if i.op == Op::Jmp && count < LONGEST && !OUTSIDE.contains(&i.immediate) {
                // The code goes on there
                at = i.immediate;
                continue
            } else if let Some((record, after)) = self.compare_and_jump(&i) {
                count += 1;
                next = after;
                ends = false;
                record
            } else {
                match self.shorten(&i) {
                    Some(record) => record,
                    None => {
                        self.code.slow.push(i);
                        Record { immediate: self.code.slow.len() as u32 - 1, ..self.record(Do::Slow, &i) }
                    },
                }
            };
            self.code.records.push(Record { count: count as u8, ..record });
            self.code.origins.push(at);
            if ends {
                break
            }
            at = next;
            if count >= LONGEST {
                self.code.records.push(Record { count: count as u8, link: at, ..self.record(Do::Jump, &i) });
                self.code.origins.push(at);
                break
            }
        }
        // Reading beyond the end of the memory is only bad if the program gets there
        self.memory.take_fault();
        first
    }

    fn record(&self, what: Do, i: &Instruction) -> Record {
        Record {
            what,
            a: i.reg,
            b: i.rm,
            // An address in the thread's own block mostly has no register
            base: if i.fs { FS as u8 } else { i.base },
            index: i.index,
            scale: i.scale,
            kind: i.kind,
            count: 0,
            displacement: i.displacement,
            immediate: i.immediate,
            link: 0,
        }
    }

    /// A comparison or test together with the jump after it, if this is one, and the address after both
    pub(super) fn compare_and_jump(&mut self, i: &Instruction) -> Option<(Record, u32)> {
        if !matches!(i.op, Op::Test) && !(i.op == Op::Alu && i.kind == 7) || i.size == 1 || i.fs {
            return None
        }
        let jump = self.read(i.next);
        if jump.op != Op::Jcc || matches!(jump.kind, 0 | 1 | 10 | 11) {
            return None
        }
        let equal = jump.kind & 14 == 4;
        let what = match (i.op, i.size, i.form, i.memory) {
            (Op::Alu, 2, Form::RmReg | Form::RegRm, false) => [Do::OrderRR, Do::EqualRR],
            (Op::Alu, 2, Form::RmImm, false) => [Do::OrderRN, Do::EqualRN],
            (Op::Alu, 2, Form::RegRm, true) => [Do::OrderRM, Do::EqualRM],
            (Op::Alu, 2, Form::RmReg, true) => [Do::OrderMR, Do::EqualMR],
            (Op::Alu, 2, Form::RmImm, true) => [Do::OrderMN, Do::EqualMN],
            (Op::Alu, _, Form::RmReg | Form::RegRm, false) => [Do::Order8RR, Do::Equal8RR],
            (Op::Alu, _, Form::RmImm, false) => [Do::Order8RN, Do::Equal8RN],
            (Op::Alu, _, Form::RegRm, true) => [Do::Order8RM, Do::Equal8RM],
            (Op::Alu, _, Form::RmReg, true) => [Do::Order8MR, Do::Equal8MR],
            (Op::Alu, _, Form::RmImm, true) => [Do::Order8MN, Do::Equal8MN],
            (_, 2, Form::RmImm, false) => [Do::OrderAndRN, Do::ZeroRN],
            (_, 2, Form::RmImm, true) => [Do::OrderAndMN, Do::ZeroMN],
            (_, 2, _, false) => [Do::OrderAndRR, Do::ZeroRR],
            (_, _, Form::RmImm, false) => [Do::Order8AndRN, Do::Zero8AndRN],
            (_, _, Form::RmImm, true) => [Do::Order8AndMN, Do::Zero8AndMN],
            (_, _, _, false) => [Do::Order8AndRR, Do::Zero8AndRR],
            _ => return None,
        }[usize::from(equal)];
        let mut record = self.record(what, i);
        if let (Form::RmReg | Form::RmImm, false) = (i.form, i.memory) {
            // a is the first one
            (record.a, record.b) = (i.rm, i.reg);
        }
        let steps = &mut 24;
        let dead = self.unread(jump.next, ALL, steps) && self.unread(jump.immediate, ALL, steps);
        record.kind = jump.kind | if dead { 0 } else { FLAGS };
        record.link = jump.immediate;
        Some((record, jump.next))
    }

    /// The record for an instruction, or None if there isn't a fast way
    fn shorten(&mut self, i: &Instruction) -> Option<Record> {
        if i.fs && i.base != NO_REGISTER && i.op != Op::Lea {
            return None
        }
        let mut r = self.record(Do::Slow, i);
        let near = i.index == NO_REGISTER;
        let pick = |near_one: Do, other: Do| if near { near_one } else { other };
        // Most instructions with one operand of 32 bits only have a register there
        let register = !i.memory && i.size == 2;
        r.what = match (i.op, i.form, i.memory) {
            (Op::Nop, ..) => Do::Nop,
            (Op::Mov, form, memory) => return self.shorten_move(i, form, memory),
            (Op::Lea, ..) if i.size == 2 => {
                r.base = i.base;
                pick(Do::LeaP, Do::LeaM)
            },
            (Op::Push, Form::RmImm, _) if i.size == 2 => Do::PushN,
            (Op::Push, _, true) if i.size == 2 => pick(Do::PushP, Do::PushM),
            (Op::Push, ..) if register => Do::PushR,
            (Op::Pop, ..) if register => Do::PopR,
            (Op::Leave, ..) => Do::Leave,
            (Op::Jcc, ..) => {
                r.link = i.immediate;
                Do::JumpIf
            },
            (Op::Jmp, ..) => {
                r.link = i.immediate;
                Do::Jump
            },
            (Op::JmpTo, _, memory) => {
                if memory {
                    Do::JumpM
                } else {
                    Do::JumpR
                }
            },
            (Op::Call, ..) => {
                r.link = i.immediate;
                r.immediate = i.next;
                Do::Call
            },
            (Op::CallTo, _, memory) => {
                r.immediate = i.next;
                if memory {
                    Do::CallM
                } else {
                    Do::CallR
                }
            },
            (Op::Ret, ..) => Do::Return,
            (Op::Movzx | Op::Movsx, _, memory) if i.kind == 2 => {
                if !memory && i.size == 0 {
                    (r.b, r.kind) = part(i.rm);
                }
                match (i.op, i.size, memory) {
                    (Op::Movzx, 0, false) => Do::Zero8RR,
                    (Op::Movzx, 0, true) => pick(Do::Zero8RP, Do::Zero8RM),
                    (Op::Movzx, _, false) => Do::Zero16RR,
                    (Op::Movzx, _, true) => Do::Zero16RM,
                    (_, 0, false) => Do::Sign8RR,
                    (_, 0, true) => Do::Sign8RM,
                    (_, _, false) => Do::Sign16RR,
                    (_, _, true) => Do::Sign16RM,
                }
            },
            (Op::Alu | Op::Test, ..) if i.size == 2 => return self.shorten_calculation(i),
            (Op::Alu | Op::Test, ..) if i.size == 0 => return self.shorten_calculation_8(i),
            (Op::Alu | Op::Test, ..) => return Some(self.shorten_calculation_16(i)),
            (Op::Inc | Op::Dec, _, memory) => {
                let dead = i.size == 2 && self.unread(i.next, ALL & !CARRY, &mut 24);
                r.a = if dead { i.rm } else { i.size };
                r.kind = if i.op == Op::Inc { 0 } else { 5 };
                r.immediate = if i.op == Op::Inc { 1 } else { u32::MAX };
                match (dead, memory) {
                    (true, true) => Do::AddMN,
                    (true, false) => Do::AddRN,
                    (_, true) if i.size == 2 => Do::IncM,
                    (_, true) => return None,
                    (_, false) => Do::IncR,
                }
            },
            (Op::Not, ..) if register => Do::NotR,
            (Op::Neg, ..) if register => {
                if self.all_unread(i.next) {
                    Do::NegR
                } else {
                    Do::NegFlagsR
                }
            },
            (Op::Shift, form, false) => {
                let number = form == Form::RmImm;
                if number && i.immediate & 31 == 0 {
                    Do::Nop
                } else if register && i.kind >= 4 && self.all_unread(i.next) {
                    let kind = usize::from(i.kind - 4);
                    if number {
                        [Do::ShlRN, Do::ShrRN, Do::ShlRN, Do::SarRN][kind]
                    } else {
                        [Do::ShlRC, Do::ShrRC, Do::ShlRC, Do::SarRC][kind]
                    }
                } else {
                    r.a = i.size;
                    if number {
                        Do::ShiftRN
                    } else {
                        Do::ShiftRC
                    }
                }
            },
            (Op::Shld, Form::RmReg, _) if register => Do::ShldRC,
            (Op::Shrd, Form::RmReg, _) if register => Do::ShrdRC,
            (Op::MulWide | Op::ImulWide, _, memory) if i.size == 2 => match (i.op, memory) {
                (Op::MulWide, false) => Do::MulWideR,
                (Op::MulWide, true) => Do::MulWideM,
                (_, false) => Do::ImulWideR,
                (_, true) => Do::ImulWideM,
            },
            (Op::Div, ..) if register => Do::DivR,
            (Op::Idiv, ..) if register => Do::IdivR,
            (Op::Lahf, ..) => Do::Lahf,
            (Op::Xchg, ..) if register => Do::Xchg,
            (Op::Imul, form, memory) if i.size == 2 && self.unread(i.next, CARRY | OVERFLOW, &mut 24) => {
                match (form, memory) {
                    (Form::RmImm, false) => Do::MulRRN,
                    (Form::RmImm, true) => Do::MulRMN,
                    (_, false) => Do::MulRR,
                    (_, true) => Do::MulRM,
                }
            },
            (Op::Setcc, _, false) => {
                (r.b, r.a) = part(i.rm);
                Do::Set8R
            },
            (Op::Cmovcc, _, memory) if i.size == 2 => {
                if memory {
                    Do::MovIfRM
                } else {
                    Do::MovIfRR
                }
            },
            (Op::Cdq, ..) if i.size == 2 => Do::Cdq,
            (Op::Sse, _, memory) => {
                // (A store with registers on both sides goes to the second one)
                if !memory && matches!(i.immediate, 0x211 | 0x311) {
                    (r.a, r.b) = (i.rm, i.reg);
                }
                shorten_sse(i, memory)?
            },
            (Op::X87, _, memory) => {
                r.kind = (i.immediate & 7) as u8;
                // (Two of these are comparisons that take more off the stack)
                match (i.immediate >> 8, i.reg, memory) {
                    (0, _, true) => Do::FcalcM32,
                    (4, _, true) => Do::FcalcM64,
                    (0, _, false) => Do::FcalcR,
                    (4, 0 | 1 | 4..=7, false) => Do::FcalcToR,
                    (6, 0 | 1 | 4..=7, false) => Do::FcalcToRP,
                    (3, 3, true) => Do::Fistp32,
                    (1, 5, true) => Do::Fldcw,
                    (1, 7, true) => Do::Fstcw,
                    (1, 0, true) => Do::Fld32,
                    (5, 0, true) => Do::Fld64,
                    (3, 0, true) => Do::Fild,
                    (1, 2, true) => Do::Fst32,
                    (5, 2, true) => Do::Fst64,
                    (1, 3, true) => Do::Fstp32,
                    (5, 3, true) => Do::Fstp64,
                    (1, 0, false) => Do::FldR,
                    (1, 1, false) => Do::Fxch,
                    _ => return None,
                }
            },
            _ => return None,
        };
        Some(r)
    }

    fn shorten_move(&mut self, i: &Instruction, form: Form, memory: bool) -> Option<Record> {
        let mut r = self.record(Do::Slow, i);
        let near = i.index == NO_REGISTER;
        let pick = |near_one: Do, other: Do| if near { near_one } else { other };
        r.what = match (i.size, form, memory) {
            (2, Form::RmReg, false) => {
                (r.a, r.b) = (i.rm, i.reg);
                Do::MovRR
            },
            (2, Form::RegRm, false) => Do::MovRR,
            (2, Form::RmImm, false) => {
                r.a = i.rm;
                Do::MovRN
            },
            (2, Form::RegRm, true) => pick(Do::MovRP, Do::MovRM),
            (2, Form::RmReg, true) => pick(Do::MovPR, Do::MovMR),
            (2, Form::RmImm, true) => pick(Do::MovPN, Do::MovMN),
            (1, Form::RmReg, false) => {
                (r.a, r.b) = (i.rm, i.reg);
                Do::Mov16RR
            },
            (1, Form::RegRm, false) => Do::Mov16RR,
            (1, Form::RmImm, false) => {
                r.a = i.rm;
                Do::Mov16RN
            },
            (1, Form::RegRm, true) => Do::Mov16RM,
            (1, Form::RmReg, true) => Do::Mov16MR,
            (1, Form::RmImm, true) => Do::Mov16MN,
            (0, Form::RmImm, true) => Do::Mov8MN,
            (0, Form::RmImm, false) => {
                (r.a, r.kind) = part(i.rm);
                Do::Mov8RN
            },
            (0, form, false) => {
                let (to, from) = if form == Form::RegRm { (i.reg, i.rm) } else { (i.rm, i.reg) };
                let ((a, first), (b, second)) = (part(to), part(from));
                (r.a, r.b, r.kind) = (a, b, first | second << 4);
                Do::Mov8RR
            },
            (0, form, true) => {
                (r.a, r.kind) = part(i.reg);
                if form == Form::RegRm {
                    Do::Mov8RM
                } else {
                    Do::Mov8MR
                }
            },
            _ => return None,
        };
        Some(r)
    }

    /// Calculations with 32 bits
    fn shorten_calculation(&mut self, i: &Instruction) -> Option<Record> {
        let mut r = self.record(Do::Slow, i);
        if !i.memory && i.form != Form::RegRm {
            (r.a, r.b) = (i.rm, i.reg);
        }
        // Taking arguments off the stack is mostly the last thing before returning. Those flags mean nothing.
        let cleaning = i.op == Op::Alu && !i.memory && i.rm == ESP as u8 && self.read(i.next).op == Op::Ret;
        let dead = cleaning || self.all_unread(i.next);
        let same = !i.memory && i.form != Form::RmImm && i.rm == i.reg;
        // Where the operands are: registers, a register and a number, a register and memory, and so on
        let place = match (i.form, i.memory) {
            (Form::RmReg | Form::RegRm, false) => 0,
            (Form::RmImm, false) => 1,
            (Form::RegRm, true) => 2,
            (Form::RmReg, true) => 3,
            (Form::RmImm, true) => 4,
        };
        r.what = match (i.op, i.kind) {
            (Op::Test, _) | (_, 7) if dead && !i.memory => Do::Nop,
            (Op::Test, _) => match place {
                0 => Do::TestRR,
                1 => Do::TestRN,
                4 => Do::TestMN,
                // Both orders are the same
                _ => Do::TestMR,
            },
            (_, 7) => [Do::CmpRR, Do::CmpRN, Do::CmpRM, Do::CmpMR, Do::CmpMN][place],
            (_, 6) if dead && same => {
                r.immediate = 0;
                Do::MovRN
            },
            (_, 0) if dead => [Do::AddRR, Do::AddRN, Do::AddRM, Do::AddMR, Do::AddMN][place],
            (_, 5) if dead => {
                if i.form == Form::RmImm {
                    r.immediate = i.immediate.wrapping_neg();
                }
                [Do::SubRR, Do::AddRN, Do::SubRM, Do::SubMR, Do::AddMN][place]
            },
            (_, 1) if dead => [Do::OrRR, Do::OrRN, Do::OrRM, Do::AluMR, Do::AluMN][place],
            (_, 4) if dead => [Do::AndRR, Do::AndRN, Do::AndRM, Do::AluMR, Do::AluMN][place],
            (_, 6) if dead => [Do::XorRR, Do::XorRN, Do::XorRM, Do::AluMR, Do::AluMN][place],
            _ => [Do::AluRR, Do::AluRN, Do::AluRM, Do::AluMR, Do::AluMN][place],
        };
        Some(r)
    }

    /// Calculations with 8 bits
    fn shorten_calculation_8(&mut self, i: &Instruction) -> Option<Record> {
        let mut r = self.record(Do::Slow, i);
        let dead = self.all_unread(i.next);
        let ((reg, reg_shift), (rm, rm_shift)) = (part(i.reg), part(i.rm));
        let test = i.op == Op::Test;
        r.what = match (i.form, i.memory) {
            (Form::RmImm, false) => {
                (r.a, r.scale) = (rm, rm_shift);
                match i.kind {
                    _ if test => Do::Test8RN,
                    4 if dead => {
                        r.immediate = !((!i.immediate & 0xff) << rm_shift);
                        Do::And8RN
                    },
                    1 if dead => {
                        r.immediate = (i.immediate & 0xff) << rm_shift;
                        Do::Or8RN
                    },
                    _ => Do::Alu8RN,
                }
            },
            (Form::RmImm, true) => {
                if test {
                    Do::Test8MN
                } else {
                    Do::Alu8MN
                }
            },
            (form, false) => {
                let same = i.reg == i.rm;
                if form == Form::RegRm {
                    (r.a, r.b, r.scale) = (reg, rm, reg_shift | rm_shift << 4);
                } else {
                    (r.a, r.b, r.scale) = (rm, reg, rm_shift | reg_shift << 4);
                }
                match i.kind {
                    _ if test => Do::Test8RR,
                    6 if dead && same => {
                        r.immediate = !(0xff << reg_shift);
                        Do::And8RN
                    },
                    _ => Do::Alu8RR,
                }
            },
            // (Here the scale belongs to the address, so the register's place has to go into the number)
            (form, true) => {
                (r.a, r.immediate) = (reg, reg_shift.into());
                if test {
                    Do::Test8MR
                } else if form == Form::RegRm {
                    Do::Alu8RM
                } else {
                    Do::Alu8MR
                }
            },
        };
        Some(r)
    }

    /// Calculations with 16 bits
    fn shorten_calculation_16(&self, i: &Instruction) -> Record {
        let mut r = self.record(Do::Slow, i);
        r.kind = match i.op {
            Op::Test => 4 | NO_RESULT,
            _ if i.kind == 7 => 7 | NO_RESULT,
            _ => i.kind,
        };
        r.what = match (i.form, i.memory) {
            (Form::RmReg, false) => {
                (r.a, r.b) = (i.rm, i.reg);
                Do::Alu16RR
            },
            (Form::RegRm, false) => Do::Alu16RR,
            (Form::RmImm, false) => {
                r.a = i.rm;
                Do::Alu16RN
            },
            (Form::RegRm, true) => Do::Alu16RM,
            (Form::RmReg, true) => Do::Alu16MR,
            (Form::RmImm, true) => Do::Alu16MN,
        };
        r
    }
}

/// The nearest whole number, as cvtsd2si gives it
fn nearest(value: f64) -> u32 {
    to_i32(value, Mode::Nearest) as u32
}

fn shorten_sse(i: &Instruction, memory: bool) -> Option<Do> {
    Some(match (i.immediate, memory) {
        (0x210, true) => Do::LoadS,
        (0x211, true) => Do::StoreS,
        (0x310 | 0x27e, true) => Do::LoadD,
        (0x311 | 0x1d6 | 0x113 | 0x013, true) => Do::StoreD,
        (0x112 | 0x012, true) => Do::LoadLowD,
        (0x116 | 0x016, true) => Do::LoadHighD,
        (0x210 | 0x211, false) => Do::MovLowS,
        (0x310 | 0x311, false) => Do::MovLowD,
        (0x028 | 0x128 | 0x010 | 0x110 | 0x16f | 0x26f, false) => Do::MovX,
        (0x057 | 0x157 | 0x1ef, false) if i.reg == i.rm => Do::ZeroX,
        (0x028 | 0x128 | 0x010 | 0x110 | 0x16f | 0x26f, true) => Do::LoadX,
        (0x029 | 0x129 | 0x011 | 0x111 | 0x17f | 0x27f, true) => Do::StoreX,
        (0x258, false) => Do::AddSR,
        (0x258, true) => Do::AddSM,
        (0x25c, false) => Do::SubSR,
        (0x25c, true) => Do::SubSM,
        (0x259, false) => Do::MulSR,
        (0x259, true) => Do::MulSM,
        (0x25e, false) => Do::DivSR,
        (0x25e, true) => Do::DivSM,
        (0x358, false) => Do::AddDR,
        (0x358, true) => Do::AddDM,
        (0x35c, false) => Do::SubDR,
        (0x35c, true) => Do::SubDM,
        (0x359, false) => Do::MulDR,
        (0x359, true) => Do::MulDM,
        (0x35e, false) => Do::DivDR,
        (0x35e, true) => Do::DivDM,
        (0x158, false) => Do::AddXDR,
        (0x158, true) => Do::AddXDM,
        (0x15c, false) => Do::SubXDR,
        (0x15c, true) => Do::SubXDM,
        (0x159, false) => Do::MulXDR,
        (0x159, true) => Do::MulXDM,
        (0x054 | 0x154 | 0x1db, false) => Do::AndXR,
        (0x054 | 0x154 | 0x1db, true) => Do::AndXM,
        (0x057 | 0x157 | 0x1ef, false) => Do::XorXR,
        (0x057 | 0x157 | 0x1ef, true) => Do::XorXM,
        (0x114 | 0x16c, false) => Do::LowHalves,
        (0x115 | 0x16d, false) => Do::HighHalves,
        (0x1c5, false) => Do::Extract16,
        (0x02e | 0x02f, false) => Do::CmpSR,
        (0x02e | 0x02f, true) => Do::CmpSM,
        (0x12e | 0x12f, false) => Do::CmpDR,
        (0x12e | 0x12f, true) => Do::CmpDM,
        (0x25a, false) => Do::SToDR,
        (0x25a, true) => Do::SToDM,
        (0x35a, false) => Do::DToSR,
        (0x05a, false) => Do::SToDX,
        (0x15a, false) => Do::DToSX,
        (0x22a, false) => Do::IntToSR,
        (0x22a, true) => Do::IntToSM,
        (0x32a, false) => Do::IntToDR,
        (0x32a, true) => Do::IntToDM,
        (0x22c, false) => Do::SToIntR,
        (0x22c, true) => Do::SToIntM,
        (0x32c, false) => Do::DToIntR,
        (0x32c, true) => Do::DToIntM,
        (0x32d, false) => Do::DToNearIntR,
        _ => return None,
    })
}

/// A number of 64 bits as a whole number, as cvttsd2si gives it
#[inline(always)]
fn whole(value: f64) -> u32 {
    if value > -2147483649.0 && value < 2147483648.0 {
        unsafe { value.to_int_unchecked::<i32>() as u32 }
    } else {
        0x8000_0000
    }
}

impl Cpu {
    /// Goes on to where a record's jump leads, and remembers which record that is
    #[cold]
    #[inline(never)]
    fn link(&mut self, record: usize) {
        let link = self.code.records[record].link;
        if link & LINKED != 0 {
            // It's known, but the time is up
            self.now.eip = self.code.origins[(link & !LINKED) as usize];
            return
        }
        self.now.eip = link;
        if !OUTSIDE.contains(&link) {
            let place = self.place(link);
            self.code.records[record].link = place | LINKED;
        }
    }

    /// Runs until something stops the program, or None if calculations have become unusual
    pub(super) fn run_fast(&mut self) -> Option<Stop> {
        let memory = self.memory.bytes();
        let limit = self.limit;
        let mut count = self.count;
        let tables = self.code.tables.as_ptr();
        // Everything here goes through one pointer, because registers are used while others are being changed
        let this: *mut Self = self;
        // Pointers into `records` have to be made again whenever there are more of them
        let mut base;
        // The checks are left out where they can't fail: registers are numbered up to 9 in all records, and records and
        // tables only have numbers of records that exist.
        let (at, fault) = unsafe {
            macro_rules! reg {
                ($n:expr) => {
                    *(*this).now.regs.as_mut_ptr().add($n as usize)
                };
            }
            macro_rules! xmm {
                ($n:expr) => {
                    *(*this).now.xmm.as_mut_ptr().add($n as usize)
                };
            }
            macro_rules! alu {
                ($kind:expr, $a:expr, $b:expr, $size:expr) => {{
                    let (a, b): (u32, u32) = ($a, $b);
                    (*this).now.alu($kind, a, b, $size)
                }};
            }
            // The lowest number in an SSE register
            macro_rules! low {
                ($n:expr, $type:ty) => {
                    *(&mut xmm!($n) as *mut [u64; 2]).cast::<$type>()
                };
            }
            'run: {
                'find: loop {
                    let eip = (*this).now.eip;
                    if OUTSIDE.contains(&eip) {
                        (*this).count = count;
                        return Some(Stop::Outside(eip))
                    }
                    if count >= limit {
                        (*this).count = count;
                        return Some(Stop::Limit)
                    }
                    let place = (*this).place(eip);
                    base = (*this).code.records.as_ptr();
                    let mut next = base.add(place as usize);
                    loop {
                        let i = &*next;
                        next = next.add(1);

                        macro_rules! pointer {
                            ($address:expr) => {{
                                let address: u32 = $address;
                                if address.wrapping_sub(crate::memory::LOWEST) >= crate::memory::RANGE {
                                    break 'run (i as *const Record, Fault::Memory(address))
                                }
                                memory.add(address as usize)
                            }};
                        }
                        macro_rules! load {
                            ($address:expr, $type:ty) => {
                                pointer!($address).cast::<$type>().read_unaligned()
                            };
                        }
                        macro_rules! store {
                            ($address:expr, $type:ty, $value:expr) => {{
                                let value: $type = $value;
                                pointer!($address).cast::<$type>().write_unaligned(value)
                            }};
                        }
                        // The address of a record, with one register or two
                        macro_rules! near {
                            () => {
                                reg!(i.base).wrapping_add(i.displacement)
                            };
                        }
                        macro_rules! far {
                            () => {
                                reg!(i.base)
                                    .wrapping_add(reg!(i.index).wrapping_shl(i.scale.into()))
                                    .wrapping_add(i.displacement)
                            };
                        }
                        macro_rules! push {
                            ($value:expr) => {{
                                let value: u32 = $value;
                                let top = reg!(ESP).wrapping_sub(4);
                                store!(top, u32, value);
                                reg!(ESP) = top;
                            }};
                        }
                        macro_rules! pop {
                            () => {{
                                let top = reg!(ESP);
                                let value = load!(top, u32);
                                reg!(ESP) = top.wrapping_add(4);
                                value
                            }};
                        }
                        // Registers of 8 bits
                        macro_rules! part {
                            ($n:expr, $shift:expr) => {
                                reg!($n) >> ($shift & 15) & 0xff
                            };
                        }
                        macro_rules! set_part {
                            ($n:expr, $shift:expr, $value:expr) => {{
                                let value: u32 = $value;
                                let shift = $shift & 15;
                                reg!($n) = reg!($n) & !(0xff << shift) | (value & 0xff) << shift;
                            }};
                        }
                        macro_rules! follow {
                            () => {{
                                count += u64::from(i.count);
                                if i.link & LINKED != 0 && count < limit {
                                    next = base.add((i.link & !LINKED) as usize);
                                    continue
                                }
                                (*this).link((i as *const Record).offset_from(base) as usize);
                                continue 'find
                            }};
                        }
                        macro_rules! go_to {
                            ($address:expr) => {{
                                let address: u32 = $address;
                                count += u64::from(i.count);
                                let table = *tables.cast::<*const Places>().add((address >> 16) as usize);
                                let place = *(*table).get_unchecked((address & 0xffff) as usize);
                                if place != 0 && count < limit {
                                    next = base.add(place as usize);
                                    continue
                                }
                                (*this).now.eip = address;
                                continue 'find
                            }};
                        }
                        // A comparison with a jump
                        macro_rules! equal {
                            ($a:expr, $b:expr, $size:expr) => {{
                                let (a, b): (u32, u32) = ($a, $b);
                                if i.kind & FLAGS != 0 {
                                    alu!(7, a, b, $size);
                                }
                                if (a == b) != (i.kind & 1 != 0) {
                                    follow!()
                                }
                            }};
                        }
                        macro_rules! order {
                            ($a:expr, $b:expr) => {{
                                let (a, b): (u32, u32) = ($a, $b);
                                if i.kind & FLAGS != 0 {
                                    alu!(7, a, b, 2);
                                }
                                if holds(i.kind, a, b) {
                                    follow!()
                                }
                            }};
                        }
                        // The same for 8 bits. Signs are compared right if the numbers are at the top.
                        macro_rules! order_8 {
                            ($a:expr, $b:expr) => {{
                                let (a, b): (u32, u32) = ($a, $b);
                                if i.kind & FLAGS != 0 {
                                    alu!(7, a, b, 0);
                                }
                                if holds(i.kind, a << 24, b << 24) {
                                    follow!()
                                }
                            }};
                        }
                        // Calculations with 16 bits: the first operand, the second one, and what to do with the result
                        macro_rules! alu_16 {
                            ($a:expr, $b:expr, $store:expr) => {{
                                let result = alu!(i.kind & 7, u32::from($a), u32::from($b), 1);
                                if i.kind & NO_RESULT == 0 {
                                    #[allow(clippy::redundant_closure_call)]
                                    $store(result as u16);
                                }
                            }};
                        }
                        macro_rules! multiply_wide {
                            ($type:ty, $wide:ty, $b:expr) => {{
                                let b = $b as $type;
                                let product = <$wide>::from(reg!(0) as $type) * <$wide>::from(b);
                                let wide = product != <$wide>::from(product as $type);
                                reg!(0) = product as u32;
                                reg!(2) = (product >> 32) as u32;
                                (*this).now.carry = wide;
                                (*this).now.overflow = wide;
                            }};
                        }
                        macro_rules! calculate_both {
                            ($op:tt, $b:expr) => {{
                                let b: [u64; 2] = $b;
                                let a = xmm!(i.a);
                                for (n, place) in xmm!(i.a).iter_mut().enumerate() {
                                    let (a, b) = (f64::from_bits(a[n]), f64::from_bits(b[n]));
                                    let result = a $op b;
                                    *place = if result.is_nan() { nan_of(a, b) } else { result }.to_bits();
                                }
                            }};
                        }
                        // 128 bits from memory
                        macro_rules! load_both {
                            () => {{
                                let address = far!();
                                [load!(address, u64), load!(address.wrapping_add(8), u64)]
                            }};
                        }
                        macro_rules! calculate {
                            ($type:ty, $op:tt, $b:expr) => {{
                                let b: $type = $b;
                                let a = low!(i.a, $type);
                                let mut result = a $op b;
                                if result.is_nan() {
                                    result = nan_of(a, b);
                                }
                                low!(i.a, $type) = result;
                            }};
                        }

                        match i.what {
                            Do::Nop => (),
                            Do::MovRR => reg!(i.a) = reg!(i.b),
                            Do::MovRN => reg!(i.a) = i.immediate,
                            Do::MovRP => reg!(i.a) = load!(near!(), u32),
                            Do::MovRM => reg!(i.a) = load!(far!(), u32),
                            Do::MovPR => store!(near!(), u32, reg!(i.a)),
                            Do::MovMR => store!(far!(), u32, reg!(i.a)),
                            Do::MovPN => store!(near!(), u32, i.immediate),
                            Do::MovMN => store!(far!(), u32, i.immediate),
                            Do::LeaP => reg!(i.a) = near!(),
                            Do::LeaM => reg!(i.a) = far!(),
                            Do::PushR => push!(reg!(i.b)),
                            Do::PushN => push!(i.immediate),
                            Do::PushP => push!(load!(near!(), u32)),
                            Do::PushM => push!(load!(far!(), u32)),
                            Do::PopR => {
                                let value = pop!();
                                reg!(i.b) = value;
                            },
                            Do::Leave => {
                                let frame = reg!(EBP);
                                let value = load!(frame, u32);
                                reg!(ESP) = frame.wrapping_add(4);
                                reg!(EBP) = value;
                            },
                            Do::Jump => follow!(),
                            Do::JumpR => go_to!(reg!(i.b)),
                            Do::JumpM => go_to!(load!(far!(), u32)),
                            Do::JumpIf => {
                                if (*this).now.condition(i.kind) {
                                    follow!()
                                }
                            },
                            Do::Call => {
                                push!(i.immediate);
                                follow!()
                            },
                            Do::CallR => {
                                let target = reg!(i.b);
                                push!(i.immediate);
                                go_to!(target)
                            },
                            Do::CallM => {
                                let target = load!(far!(), u32);
                                push!(i.immediate);
                                go_to!(target)
                            },
                            Do::Return => {
                                let target = pop!();
                                reg!(ESP) = reg!(ESP).wrapping_add(i.immediate);
                                go_to!(target)
                            },

                            Do::Mov8RR => set_part!(i.a, i.kind, part!(i.b, i.kind >> 4)),
                            Do::Mov8RN => set_part!(i.a, i.kind, i.immediate),
                            Do::Mov8RM => {
                                let value = load!(far!(), u8);
                                set_part!(i.a, i.kind, value.into());
                            },
                            Do::Mov8MR => store!(far!(), u8, part!(i.a, i.kind) as u8),
                            Do::Mov8MN => store!(far!(), u8, i.immediate as u8),
                            Do::Mov16RR => reg!(i.a) = reg!(i.a) & 0xffff_0000 | reg!(i.b) & 0xffff,
                            Do::Mov16RN => reg!(i.a) = reg!(i.a) & 0xffff_0000 | i.immediate & 0xffff,
                            Do::Mov16RM => {
                                let value = load!(far!(), u16);
                                reg!(i.a) = reg!(i.a) & 0xffff_0000 | u32::from(value);
                            },
                            Do::Mov16MR => store!(far!(), u16, reg!(i.a) as u16),
                            Do::Mov16MN => store!(far!(), u16, i.immediate as u16),
                            Do::Zero8RR => reg!(i.a) = part!(i.b, i.kind),
                            Do::Zero8RP => reg!(i.a) = load!(near!(), u8).into(),
                            Do::Zero8RM => reg!(i.a) = load!(far!(), u8).into(),
                            Do::Zero16RR => reg!(i.a) = reg!(i.b) & 0xffff,
                            Do::Zero16RM => reg!(i.a) = load!(far!(), u16).into(),
                            Do::Sign8RR => reg!(i.a) = part!(i.b, i.kind) as i8 as u32,
                            Do::Sign8RM => reg!(i.a) = load!(far!(), i8) as u32,
                            Do::Sign16RR => reg!(i.a) = reg!(i.b) as i16 as u32,
                            Do::Sign16RM => reg!(i.a) = load!(far!(), i16) as u32,

                            Do::AddRR => reg!(i.a) = reg!(i.a).wrapping_add(reg!(i.b)),
                            Do::AddRN => reg!(i.a) = reg!(i.a).wrapping_add(i.immediate),
                            Do::AddRM => reg!(i.a) = reg!(i.a).wrapping_add(load!(far!(), u32)),
                            Do::AddMR => {
                                let place = pointer!(far!()).cast::<u32>();
                                place.write_unaligned(place.read_unaligned().wrapping_add(reg!(i.a)));
                            },
                            Do::AddMN => {
                                let place = pointer!(far!()).cast::<u32>();
                                place.write_unaligned(place.read_unaligned().wrapping_add(i.immediate));
                            },
                            Do::SubRR => reg!(i.a) = reg!(i.a).wrapping_sub(reg!(i.b)),
                            Do::SubRM => reg!(i.a) = reg!(i.a).wrapping_sub(load!(far!(), u32)),
                            Do::SubMR => {
                                let place = pointer!(far!()).cast::<u32>();
                                place.write_unaligned(place.read_unaligned().wrapping_sub(reg!(i.a)));
                            },
                            Do::AndRR => reg!(i.a) &= reg!(i.b),
                            Do::AndRN => reg!(i.a) &= i.immediate,
                            Do::AndRM => reg!(i.a) &= load!(far!(), u32),
                            Do::OrRR => reg!(i.a) |= reg!(i.b),
                            Do::OrRN => reg!(i.a) |= i.immediate,
                            Do::OrRM => reg!(i.a) |= load!(far!(), u32),
                            Do::XorRR => reg!(i.a) ^= reg!(i.b),
                            Do::XorRN => reg!(i.a) ^= i.immediate,
                            Do::XorRM => reg!(i.a) ^= load!(far!(), u32),
                            Do::ShlRN => reg!(i.b) = reg!(i.b).wrapping_shl(i.immediate),
                            Do::ShrRN => reg!(i.b) = reg!(i.b).wrapping_shr(i.immediate),
                            Do::SarRN => reg!(i.b) = (reg!(i.b) as i32).wrapping_shr(i.immediate) as u32,
                            Do::ShlRC => reg!(i.b) = reg!(i.b).wrapping_shl(reg!(ECX)),
                            Do::ShrRC => reg!(i.b) = reg!(i.b).wrapping_shr(reg!(ECX)),
                            Do::SarRC => reg!(i.b) = (reg!(i.b) as i32).wrapping_shr(reg!(ECX)) as u32,
                            Do::NotR => reg!(i.b) = !reg!(i.b),
                            Do::NegR => reg!(i.b) = reg!(i.b).wrapping_neg(),
                            Do::MulRR => reg!(i.a) = reg!(i.a).wrapping_mul(reg!(i.b)),
                            Do::MulRM => reg!(i.a) = reg!(i.a).wrapping_mul(load!(far!(), u32)),
                            Do::MulRRN => reg!(i.a) = reg!(i.b).wrapping_mul(i.immediate),
                            Do::MulRMN => reg!(i.a) = load!(far!(), u32).wrapping_mul(i.immediate),
                            Do::And8RN => reg!(i.a) &= i.immediate,
                            Do::Or8RN => reg!(i.a) |= i.immediate,

                            Do::AluRR => reg!(i.a) = alu!(i.kind, reg!(i.a), reg!(i.b), 2),
                            Do::AluRN => reg!(i.a) = alu!(i.kind, reg!(i.a), i.immediate, 2),
                            Do::AluRM => {
                                let b = load!(far!(), u32);
                                reg!(i.a) = alu!(i.kind, reg!(i.a), b, 2);
                            },
                            Do::AluMR => {
                                let place = pointer!(far!()).cast::<u32>();
                                place.write_unaligned(alu!(i.kind, place.read_unaligned(), reg!(i.a), 2));
                            },
                            Do::AluMN => {
                                let place = pointer!(far!()).cast::<u32>();
                                place.write_unaligned(alu!(i.kind, place.read_unaligned(), i.immediate, 2));
                            },
                            Do::Alu8RR => {
                                let (a, b) = (part!(i.a, i.scale), part!(i.b, i.scale >> 4));
                                let result = alu!(i.kind, a, b, 0);
                                if i.kind != 7 {
                                    set_part!(i.a, i.scale, result);
                                }
                            },
                            Do::Alu8RN => {
                                let result = alu!(i.kind, part!(i.a, i.scale), i.immediate, 0);
                                if i.kind != 7 {
                                    set_part!(i.a, i.scale, result);
                                }
                            },
                            Do::Alu8RM => {
                                let b = load!(far!(), u8);
                                let result = alu!(i.kind, part!(i.a, i.immediate), b.into(), 0);
                                if i.kind != 7 {
                                    set_part!(i.a, i.immediate, result);
                                }
                            },
                            Do::Alu8MR => {
                                let place = pointer!(far!());
                                let result = alu!(i.kind, place.read().into(), part!(i.a, i.immediate), 0);
                                if i.kind != 7 {
                                    place.write(result as u8);
                                }
                            },
                            Do::Alu8MN => {
                                let place = pointer!(far!());
                                let result = alu!(i.kind, place.read().into(), i.immediate, 0);
                                if i.kind != 7 {
                                    place.write(result as u8);
                                }
                            },
                            Do::CmpRR => {
                                alu!(7, reg!(i.a), reg!(i.b), 2);
                            },
                            Do::CmpRN => {
                                alu!(7, reg!(i.a), i.immediate, 2);
                            },
                            Do::CmpRM => {
                                let b = load!(far!(), u32);
                                alu!(7, reg!(i.a), b, 2);
                            },
                            Do::CmpMR => {
                                let a = load!(far!(), u32);
                                alu!(7, a, reg!(i.a), 2);
                            },
                            Do::CmpMN => {
                                let a = load!(far!(), u32);
                                alu!(7, a, i.immediate, 2);
                            },
                            Do::TestRR => {
                                alu!(4, reg!(i.a), reg!(i.b), 2);
                            },
                            Do::TestRN => {
                                alu!(4, reg!(i.a), i.immediate, 2);
                            },
                            Do::TestMN => {
                                let a = load!(far!(), u32);
                                alu!(4, a, i.immediate, 2);
                            },
                            Do::TestMR => {
                                let a = load!(far!(), u32);
                                alu!(4, a, reg!(i.a), 2);
                            },
                            Do::Test8RR => {
                                alu!(4, part!(i.a, i.scale), part!(i.b, i.scale >> 4), 0);
                            },
                            Do::Test8RN => {
                                alu!(4, part!(i.a, i.scale), i.immediate, 0);
                            },
                            Do::Test8MN => {
                                let a = load!(far!(), u8);
                                alu!(4, a.into(), i.immediate, 0);
                            },
                            Do::Test8MR => {
                                let a = load!(far!(), u8);
                                alu!(4, a.into(), part!(i.a, i.immediate), 0);
                            },
                            Do::Alu16RR => alu_16!(reg!(i.a) as u16, reg!(i.b) as u16, |value: u16| {
                                reg!(i.a) = reg!(i.a) & 0xffff_0000 | u32::from(value);
                            }),
                            Do::Alu16RN => alu_16!(reg!(i.a) as u16, i.immediate as u16, |value: u16| {
                                reg!(i.a) = reg!(i.a) & 0xffff_0000 | u32::from(value);
                            }),
                            Do::Alu16RM => {
                                let b = load!(far!(), u16);
                                alu_16!(reg!(i.a) as u16, b, |value: u16| {
                                    reg!(i.a) = reg!(i.a) & 0xffff_0000 | u32::from(value);
                                })
                            },
                            Do::Alu16MR => {
                                let place = pointer!(far!()).cast::<u16>();
                                alu_16!(place.read_unaligned(), reg!(i.a) as u16, |value| place.write_unaligned(value))
                            },
                            Do::Alu16MN => {
                                let place = pointer!(far!()).cast::<u16>();
                                let number = i.immediate as u16;
                                alu_16!(place.read_unaligned(), number, |value| place.write_unaligned(value))
                            },
                            Do::IncR => {
                                let now = &mut (*this).now;
                                let carry = now.carry;
                                let result = now.alu(i.kind, now.register(i.b, i.a), 1, i.a);
                                now.carry = carry;
                                now.set_register(i.b, i.a, result);
                            },
                            Do::IncM => {
                                let place = pointer!(far!()).cast::<u32>();
                                let carry = (*this).now.carry;
                                place.write_unaligned(alu!(i.kind, place.read_unaligned(), 1, 2));
                                (*this).now.carry = carry;
                            },
                            Do::NegFlagsR => reg!(i.b) = alu!(5, 0, reg!(i.b), 2),
                            Do::ShiftRN => {
                                let now = &mut (*this).now;
                                let result = now.shift(i.kind, now.register(i.b, i.a), i.immediate, i.a);
                                now.set_register(i.b, i.a, result);
                            },
                            Do::ShiftRC => {
                                let now = &mut (*this).now;
                                let result = now.shift(i.kind, now.register(i.b, i.a), now.regs[ECX], i.a);
                                now.set_register(i.b, i.a, result);
                            },
                            Do::ShldRC => {
                                let by = reg!(ECX) & 31;
                                if by != 0 {
                                    let old = reg!(i.b);
                                    let result = old << by | reg!(i.a) >> (32 - by);
                                    let now = &mut (*this).now;
                                    now.carry = old >> (32 - by) & 1 != 0;
                                    now.overflow = (result ^ old) >> 31 != 0;
                                    now.set_result(result, 2);
                                    reg!(i.b) = result;
                                }
                            },
                            Do::ShrdRC => {
                                let by = reg!(ECX) & 31;
                                if by != 0 {
                                    let old = reg!(i.b);
                                    let result = old >> by | reg!(i.a) << (32 - by);
                                    let now = &mut (*this).now;
                                    now.carry = old >> (by - 1) & 1 != 0;
                                    now.overflow = (result ^ old) >> 31 != 0;
                                    now.set_result(result, 2);
                                    reg!(i.b) = result;
                                }
                            },
                            Do::MulWideR => multiply_wide!(u32, u64, reg!(i.b)),
                            Do::MulWideM => multiply_wide!(u32, u64, load!(far!(), u32)),
                            Do::ImulWideR => multiply_wide!(i32, i64, reg!(i.b)),
                            Do::ImulWideM => multiply_wide!(i32, i64, load!(far!(), u32)),
                            Do::DivR => {
                                let divisor = reg!(i.b);
                                let (low, high) = (reg!(0), reg!(2));
                                if divisor == 0 {
                                    break 'run (i as *const Record, Fault::DivideByZero)
                                }
                                if high >= divisor {
                                    break 'run (i as *const Record, Fault::DivideOverflow)
                                }
                                if high == 0 {
                                    reg!(0) = low / divisor;
                                    reg!(2) = low % divisor;
                                } else {
                                    let dividend = u64::from(high) << 32 | u64::from(low);
                                    let divisor = u64::from(divisor);
                                    reg!(0) = (dividend / divisor) as u32;
                                    reg!(2) = (dividend % divisor) as u32;
                                }
                            },
                            Do::IdivR => {
                                let divisor = i64::from(reg!(i.b) as i32);
                                let dividend = (u64::from(reg!(2)) << 32 | u64::from(reg!(0))) as i64;
                                if divisor == 0 {
                                    break 'run (i as *const Record, Fault::DivideByZero)
                                }
                                let quotient = dividend.wrapping_div(divisor);
                                if quotient != i64::from(quotient as i32) {
                                    break 'run (i as *const Record, Fault::DivideOverflow)
                                }
                                reg!(0) = quotient as u32;
                                reg!(2) = dividend.wrapping_rem(divisor) as u32;
                            },
                            Do::Lahf => set_part!(0, 8, (*this).now.low_flags()),
                            Do::Xchg => {
                                let (a, b) = (reg!(i.a), reg!(i.b));
                                reg!(i.a) = b;
                                reg!(i.b) = a;
                            },

                            Do::EqualRR => equal!(reg!(i.a), reg!(i.b), 2),
                            Do::EqualRN => equal!(reg!(i.a), i.immediate, 2),
                            Do::EqualRM => equal!(reg!(i.a), load!(far!(), u32), 2),
                            Do::EqualMR => equal!(load!(far!(), u32), reg!(i.a), 2),
                            Do::EqualMN => equal!(load!(far!(), u32), i.immediate, 2),
                            Do::Equal8RR => {
                                equal!((*this).now.register(i.a, 0), (*this).now.register(i.b, 0), 0)
                            },
                            Do::Equal8RN => equal!((*this).now.register(i.a, 0), i.immediate & 0xff, 0),
                            Do::Equal8RM => {
                                equal!((*this).now.register(i.a, 0), u32::from(load!(far!(), u8)), 0)
                            },
                            Do::Equal8MR => {
                                equal!(u32::from(load!(far!(), u8)), (*this).now.register(i.a, 0), 0)
                            },
                            Do::Equal8MN => equal!(u32::from(load!(far!(), u8)), i.immediate & 0xff, 0),
                            Do::ZeroRR => equal!(reg!(i.a) & reg!(i.b), 0, 2),
                            Do::ZeroRN => equal!(reg!(i.a) & i.immediate, 0, 2),
                            Do::ZeroMN => equal!(load!(far!(), u32) & i.immediate, 0, 2),
                            Do::Zero8AndRR => {
                                equal!((*this).now.register(i.a, 0) & (*this).now.register(i.b, 0), 0, 0)
                            },
                            Do::Zero8AndRN => equal!((*this).now.register(i.a, 0) & i.immediate, 0, 0),
                            Do::Zero8AndMN => equal!(u32::from(load!(far!(), u8)) & i.immediate, 0, 0),
                            Do::OrderRR => order!(reg!(i.a), reg!(i.b)),
                            Do::OrderRN => order!(reg!(i.a), i.immediate),
                            Do::OrderRM => order!(reg!(i.a), load!(far!(), u32)),
                            Do::OrderMR => order!(load!(far!(), u32), reg!(i.a)),
                            Do::OrderMN => order!(load!(far!(), u32), i.immediate),
                            Do::Order8RR => order_8!((*this).now.register(i.a, 0), (*this).now.register(i.b, 0)),
                            Do::Order8RN => order_8!((*this).now.register(i.a, 0), i.immediate & 0xff),
                            Do::Order8RM => order_8!((*this).now.register(i.a, 0), u32::from(load!(far!(), u8))),
                            Do::Order8MR => order_8!(u32::from(load!(far!(), u8)), (*this).now.register(i.a, 0)),
                            Do::Order8MN => order_8!(u32::from(load!(far!(), u8)), i.immediate & 0xff),
                            Do::OrderAndRR => order!(reg!(i.a) & reg!(i.b), 0),
                            Do::OrderAndRN => order!(reg!(i.a) & i.immediate, 0),
                            Do::OrderAndMN => order!(load!(far!(), u32) & i.immediate, 0),
                            Do::Order8AndRR => order_8!((*this).now.register(i.a, 0) & (*this).now.register(i.b, 0), 0),
                            Do::Order8AndRN => order_8!((*this).now.register(i.a, 0) & i.immediate, 0),
                            Do::Order8AndMN => order_8!(u32::from(load!(far!(), u8)) & i.immediate & 0xff, 0),

                            Do::Set8R => {
                                let holds = (*this).now.condition(i.kind);
                                set_part!(i.b, i.a, holds.into());
                            },
                            Do::MovIfRR => {
                                if (*this).now.condition(i.kind) {
                                    reg!(i.a) = reg!(i.b);
                                }
                            },
                            Do::MovIfRM => {
                                let value = load!(far!(), u32);
                                if (*this).now.condition(i.kind) {
                                    reg!(i.a) = value;
                                }
                            },
                            Do::Cdq => reg!(2) = (reg!(0) as i32 >> 31) as u32,

                            Do::LoadS => xmm!(i.a) = [load!(far!(), u32).into(), 0],
                            Do::StoreS => store!(far!(), u32, xmm!(i.a)[0] as u32),
                            Do::LoadD => xmm!(i.a) = [load!(far!(), u64), 0],
                            Do::StoreD => store!(far!(), u64, xmm!(i.a)[0]),
                            Do::LoadLowD => xmm!(i.a)[0] = load!(far!(), u64),
                            Do::LoadHighD => xmm!(i.a)[1] = load!(far!(), u64),
                            Do::MovLowS => low!(i.a, u32) = low!(i.b, u32),
                            Do::MovLowD => low!(i.a, u64) = low!(i.b, u64),
                            Do::MovX => xmm!(i.a) = xmm!(i.b),
                            Do::ZeroX => xmm!(i.a) = [0; 2],
                            Do::LoadX => xmm!(i.a) = load_both!(),
                            Do::StoreX => {
                                let address = far!();
                                let value = xmm!(i.a);
                                store!(address.wrapping_add(8), u64, value[1]);
                                store!(address, u64, value[0]);
                            },
                            Do::AddSR => calculate!(f32, +, low!(i.b, f32)),
                            Do::AddSM => calculate!(f32, +, load!(far!(), f32)),
                            Do::SubSR => calculate!(f32, -, low!(i.b, f32)),
                            Do::SubSM => calculate!(f32, -, load!(far!(), f32)),
                            Do::MulSR => calculate!(f32, *, low!(i.b, f32)),
                            Do::MulSM => calculate!(f32, *, load!(far!(), f32)),
                            Do::DivSR => calculate!(f32, /, low!(i.b, f32)),
                            Do::DivSM => calculate!(f32, /, load!(far!(), f32)),
                            Do::AddDR => calculate!(f64, +, low!(i.b, f64)),
                            Do::AddDM => calculate!(f64, +, load!(far!(), f64)),
                            Do::SubDR => calculate!(f64, -, low!(i.b, f64)),
                            Do::SubDM => calculate!(f64, -, load!(far!(), f64)),
                            Do::MulDR => calculate!(f64, *, low!(i.b, f64)),
                            Do::MulDM => calculate!(f64, *, load!(far!(), f64)),
                            Do::DivDR => calculate!(f64, /, low!(i.b, f64)),
                            Do::DivDM => calculate!(f64, /, load!(far!(), f64)),
                            Do::AddXDR => calculate_both!(+, xmm!(i.b)),
                            Do::AddXDM => calculate_both!(+, load_both!()),
                            Do::SubXDR => calculate_both!(-, xmm!(i.b)),
                            Do::SubXDM => calculate_both!(-, load_both!()),
                            Do::MulXDR => calculate_both!(*, xmm!(i.b)),
                            Do::MulXDM => calculate_both!(*, load_both!()),
                            Do::AndXR => {
                                let ([a, b], [c, d]) = (xmm!(i.a), xmm!(i.b));
                                xmm!(i.a) = [a & c, b & d];
                            },
                            Do::AndXM => {
                                let ([a, b], [c, d]) = (xmm!(i.a), load_both!());
                                xmm!(i.a) = [a & c, b & d];
                            },
                            Do::XorXR => {
                                let ([a, b], [c, d]) = (xmm!(i.a), xmm!(i.b));
                                xmm!(i.a) = [a ^ c, b ^ d];
                            },
                            Do::XorXM => {
                                let ([a, b], [c, d]) = (xmm!(i.a), load_both!());
                                xmm!(i.a) = [a ^ c, b ^ d];
                            },
                            Do::LowHalves => xmm!(i.a) = [xmm!(i.a)[0], xmm!(i.b)[0]],
                            Do::HighHalves => xmm!(i.a) = [xmm!(i.a)[1], xmm!(i.b)[1]],
                            Do::Extract16 => {
                                let value = xmm!(i.b)[usize::from(i.kind >> 2 & 1)] >> (16 * (i.kind & 3));
                                reg!(i.a) = value as u32 & 0xffff;
                            },
                            Do::CmpSR => {
                                let order = low!(i.a, f32).partial_cmp(&low!(i.b, f32));
                                (*this).now.set_order(order);
                            },
                            Do::CmpSM => {
                                let b = load!(far!(), f32);
                                let order = low!(i.a, f32).partial_cmp(&b);
                                (*this).now.set_order(order);
                            },
                            Do::CmpDR => {
                                let order = low!(i.a, f64).partial_cmp(&low!(i.b, f64));
                                (*this).now.set_order(order);
                            },
                            Do::CmpDM => {
                                let b = load!(far!(), f64);
                                let order = low!(i.a, f64).partial_cmp(&b);
                                (*this).now.set_order(order);
                            },
                            Do::SToDR => low!(i.a, f64) = low!(i.b, f32).into(),
                            Do::SToDM => low!(i.a, f64) = load!(far!(), f32).into(),
                            Do::DToSR => low!(i.a, f32) = low!(i.b, f64) as f32,
                            Do::SToDX => {
                                let both = xmm!(i.b)[0];
                                let wide = |bits: u32| f64::from(f32::from_bits(bits)).to_bits();
                                xmm!(i.a) = [wide(both as u32), wide((both >> 32) as u32)];
                            },
                            Do::DToSX => {
                                let short = |bits: u64| u64::from((f64::from_bits(bits) as f32).to_bits());
                                let [first, second] = xmm!(i.b);
                                xmm!(i.a) = [short(first) | short(second) << 32, 0];
                            },
                            Do::IntToSR => low!(i.a, f32) = reg!(i.b) as i32 as f32,
                            Do::IntToSM => low!(i.a, f32) = load!(far!(), i32) as f32,
                            Do::IntToDR => low!(i.a, f64) = (reg!(i.b) as i32).into(),
                            Do::IntToDM => low!(i.a, f64) = load!(far!(), i32).into(),
                            Do::SToIntR => reg!(i.a) = whole(low!(i.b, f32).into()),
                            Do::SToIntM => reg!(i.a) = whole(load!(far!(), f32).into()),
                            Do::DToIntR => reg!(i.a) = whole(low!(i.b, f64)),
                            Do::DToIntM => reg!(i.a) = whole(load!(far!(), f64)),
                            Do::DToNearIntR => reg!(i.a) = nearest(low!(i.b, f64)),

                            Do::Fld32 => {
                                let value = load!(far!(), f32);
                                (*this).now.fpu.push_f64(value.into());
                            },
                            Do::Fld64 => {
                                let value = load!(far!(), f64);
                                (*this).now.fpu.push_f64(value);
                            },
                            Do::Fild => {
                                let value = load!(far!(), i32);
                                (*this).now.fpu.push_f64(value.into());
                            },
                            Do::Fst32 => store!(far!(), f32, (*this).now.fpu.top_f32()),
                            Do::Fst64 => store!(far!(), f64, (*this).now.fpu.top_f64()),
                            Do::Fstp32 => {
                                store!(far!(), f32, (*this).now.fpu.top_f32());
                                (*this).now.fpu.drop_top();
                            },
                            Do::Fstp64 => {
                                store!(far!(), f64, (*this).now.fpu.top_f64());
                                (*this).now.fpu.drop_top();
                            },
                            Do::Fistp32 => {
                                store!(far!(), u32, (*this).now.fpu.top_i32());
                                (*this).now.fpu.drop_top();
                            },
                            Do::FldR => (*this).now.fpu.copy_to_top(i.kind.into()),
                            Do::Fxch => (*this).now.fpu.exchange(i.kind.into()),
                            Do::FcalcM32 => {
                                let bits = load!(far!(), u32);
                                (*this).now.fpu.with_top(i.a, Number::from_f32_bits(bits));
                            },
                            Do::FcalcM64 => {
                                let bits = load!(far!(), u64);
                                (*this).now.fpu.with_top(i.a, Number::from_f64_bits(bits));
                            },
                            Do::FcalcR => (*this).now.fpu.with_top_register(i.a, i.kind.into()),
                            Do::FcalcToR => (*this).now.fpu.to_register(i.a, i.kind.into()),
                            Do::FcalcToRP => {
                                (*this).now.fpu.to_register(i.a, i.kind.into());
                                (*this).now.fpu.drop_top();
                            },
                            Do::Fldcw => {
                                let control = load!(far!(), u16);
                                (*this).now.fpu.set_control(control);
                            },
                            Do::Fstcw => store!(far!(), u16, (*this).now.fpu.control()),

                            Do::Slow => {
                                let code = &(*this).code;
                                let instruction = *code.slow.get_unchecked(i.immediate as usize);
                                let record = (i as *const Record).offset_from(base) as usize;
                                (*this).now.eip = *code.origins.get_unchecked(record);
                                (*this).count = count + u64::from(i.count);
                                match (*this).step(&instruction) {
                                    Flow::Next => (),
                                    Flow::Jump(target) => go_to!(target),
                                    Flow::Fault(fault) => break 'run (i as *const Record, fault),
                                    Flow::Mode => {
                                        if (*this).now.mxcsr & super::UNUSUAL != 0 {
                                            (*this).now.eip = instruction.next;
                                            (*this).count = count + u64::from(i.count);
                                            return None
                                        }
                                    },
                                }
                            },
                        }
                    }
                }
            }
        };
        let record = unsafe { at.offset_from(base) as usize };
        self.count = count + u64::from(self.code.records[record].count);
        self.now.eip = self.code.origins[record];
        Some(Stop::Fault(fault))
    }
}
