//! Every instruction, one at a time. The fast way leaves the ones to this that aren't used much.

use super::{
    decode::{decode, Form, Instruction, Op},
    fast::LONGEST,
    Cpu, Fault, Flow, Stop, EAX, EBP, EBX, ECX, EDI, EDX, ESI, ESP, OUTSIDE, UNUSUAL,
};

impl Cpu {
    #[inline(always)]
    fn load(&self, address: u32, size: u8) -> u32 {
        match size {
            2 => self.memory.u32(address),
            1 => self.memory.u16(address).into(),
            _ => self.memory.u8(address).into(),
        }
    }

    #[inline(always)]
    fn store(&mut self, address: u32, size: u8, value: u32) {
        match size {
            2 => self.memory.set(address, value),
            1 => self.memory.set(address, value as u16),
            _ => self.memory.set(address, value as u8),
        }
    }

    /// The operand that may be in memory
    #[inline(always)]
    fn operand(&self, i: &Instruction) -> u32 {
        if i.memory {
            self.load(self.now.address(i), i.size)
        } else {
            self.now.register(i.rm, i.size)
        }
    }

    #[inline(always)]
    fn set_operand(&mut self, i: &Instruction, value: u32) {
        if i.memory {
            self.store(self.now.address(i), i.size, value);
        } else {
            self.now.set_register(i.rm, i.size, value);
        }
    }

    /// Like `run_fast`, but without anything that makes it fast. It ends with None when calculations are usual again.
    /// Whole programs do exactly the same both ways, so the time is up in the same places, too: where `run_fast` goes
    /// from one piece of code to another.
    pub(super) fn run_slowly(&mut self) -> Option<Stop> {
        let mut piece = 0;
        let mut ended = true;
        loop {
            let at = self.now.eip;
            if ended {
                if OUTSIDE.contains(&at) {
                    return Some(Stop::Outside(at))
                }
                if self.count >= self.limit {
                    return Some(Stop::Limit)
                }
                piece = 0;
            }
            let i = decode(&self.memory, at);
            self.memory.take_fault();
            self.count += 1;
            piece += 1;
            match self.step(&i) {
                Flow::Next => {
                    self.now.eip = i.next;
                    // (A comparison and its jump are always in the same piece)
                    ended = piece >= LONGEST && self.compare_and_jump(&i).is_none();
                    self.memory.take_fault();
                },
                Flow::Jump(target) => {
                    self.now.eip = target;
                    ended = i.op != Op::Jmp || piece >= LONGEST || OUTSIDE.contains(&target);
                },
                Flow::Fault(fault) => return Some(Stop::Fault(fault)),
                Flow::Mode => {
                    self.now.eip = i.next;
                    if self.now.mxcsr & UNUSUAL == 0 && !self.slowly {
                        return None
                    }
                    ended = piece >= LONGEST;
                },
            }
        }
    }

    /// Does one instruction. If it can't be done, the registers stay as they were.
    pub(super) fn step(&mut self, i: &Instruction) -> Flow {
        let before = self.now.regs;
        let flow = self.work_out(i);
        let flow = match self.memory.take_fault() {
            Some(address) => Flow::Fault(Fault::Memory(address)),
            None => flow,
        };
        // (String instructions take care of this themselves)
        if matches!(flow, Flow::Fault(_)) && i.op != Op::Str {
            self.now.regs = before;
        }
        flow
    }

    fn work_out(&mut self, i: &Instruction) -> Flow {
        let (size, reg) = (i.size, i.reg);
        match i.op {
            Op::Bad => {
                // Maybe there wasn't even memory
                self.memory.u8(self.now.eip);
                return Flow::Fault(Fault::Instruction)
            },
            Op::Nop => (),
            Op::Mov => match i.form {
                Form::RmReg => self.set_operand(i, self.now.register(reg, size)),
                Form::RegRm => self.now.set_register(reg, size, self.operand(i)),
                Form::RmImm => self.set_operand(i, i.immediate),
            },
            Op::Lea => self.now.set_register(reg, size, self.now.plain_address(i)),
            Op::Push => {
                let value = if i.form == Form::RmImm { i.immediate } else { self.operand(i) };
                if size == 1 {
                    self.now.regs[ESP] = self.now.regs[ESP].wrapping_sub(2);
                    self.memory.set(self.now.regs[ESP], value as u16);
                } else {
                    self.push(value);
                }
            },
            Op::Pop => {
                let value = if size == 1 {
                    let value = self.memory.u16(self.now.regs[ESP]);
                    self.now.regs[ESP] = self.now.regs[ESP].wrapping_add(2);
                    value.into()
                } else {
                    self.pop()
                };
                self.set_operand(i, value);
            },
            Op::Alu => {
                let (a, b) = match i.form {
                    Form::RmReg => (self.operand(i), self.now.register(reg, size)),
                    Form::RegRm => (self.now.register(reg, size), self.operand(i)),
                    Form::RmImm => (self.operand(i), i.immediate),
                };
                let result = self.now.alu(i.kind, a, b, size);
                match i.form {
                    _ if i.kind == 7 => (),
                    Form::RegRm => self.now.set_register(reg, size, result),
                    _ => self.set_operand(i, result),
                }
            },
            Op::Test => {
                let b = if i.form == Form::RmImm { i.immediate } else { self.now.register(reg, size) };
                self.now.alu(4, self.operand(i), b, size);
            },
            Op::Inc | Op::Dec => {
                let carry = self.now.carry;
                let result = self.now.alu(if i.op == Op::Inc { 0 } else { 5 }, self.operand(i), 1, size);
                self.now.carry = carry;
                self.set_operand(i, result);
            },
            Op::Not => self.set_operand(i, !self.operand(i)),
            Op::Neg => {
                let result = self.now.alu(5, 0, self.operand(i), size);
                self.set_operand(i, result);
            },
            Op::MulWide | Op::ImulWide => self.multiply(i),
            Op::Div | Op::Idiv => return self.divide(i),
            Op::Imul => {
                let signed = |value: u32| if size == 1 { i64::from(value as i16) } else { i64::from(value as i32) };
                let a = self.operand(i);
                let b = if i.form == Form::RmImm { i.immediate } else { self.now.register(reg, size) };
                let product = signed(a) * signed(b);
                self.now.carry = product != signed(product as u32);
                self.now.overflow = self.now.carry;
                self.now.set_register(reg, size, product as u32);
            },
            Op::Shift => {
                let by = if i.form == Form::RmImm { i.immediate } else { self.now.regs[ECX] };
                let result = self.now.shift(i.kind, self.operand(i), by, size);
                self.set_operand(i, result);
            },
            Op::Shld | Op::Shrd => {
                let by = if i.form == Form::RmImm { i.immediate } else { self.now.regs[ECX] } & 31;
                let bits = 8 << size;
                let (a, b) = (u64::from(self.operand(i)), u64::from(self.now.register(reg, size)));
                if by == 0 || by > bits {
                    return Flow::Next
                }
                let (result, carry) = if i.op == Op::Shld {
                    let both = a << bits | b;
                    ((both << by >> bits) as u32, a >> (bits - by) & 1)
                } else {
                    let both = b << bits | a;
                    ((both >> by) as u32, a >> (by - 1) & 1)
                };
                let result = if size == 1 { result & 0xffff } else { result };
                self.now.carry = carry != 0;
                self.now.overflow = (result ^ a as u32) >> (bits - 1) & 1 != 0;
                self.now.set_result(result, size);
                self.set_operand(i, result);
            },
            Op::Movzx => self.now.set_register(reg, i.kind, self.operand(i)),
            Op::Movsx => {
                let value = self.operand(i);
                let value = if size == 0 { value as i8 as u32 } else { value as i16 as u32 };
                self.now.set_register(reg, i.kind, value);
            },
            Op::Setcc => self.set_operand(i, self.now.condition(i.kind).into()),
            Op::Cmovcc => {
                let value = self.operand(i);
                if self.now.condition(i.kind) {
                    self.now.set_register(reg, size, value);
                }
            },
            Op::Jcc => {
                if self.now.condition(i.kind) {
                    return Flow::Jump(i.immediate)
                }
            },
            Op::Jmp => return Flow::Jump(i.immediate),
            Op::JmpTo => return Flow::Jump(self.operand(i)),
            Op::Call => {
                self.push(i.next);
                return Flow::Jump(i.immediate)
            },
            Op::CallTo => {
                let target = self.operand(i);
                self.push(i.next);
                return Flow::Jump(target)
            },
            Op::Ret => {
                let target = self.pop();
                self.now.regs[ESP] = self.now.regs[ESP].wrapping_add(i.immediate);
                return Flow::Jump(target)
            },
            Op::Leave => {
                self.now.regs[ESP] = self.now.regs[EBP];
                self.now.regs[EBP] = self.pop();
            },
            Op::Enter => {
                self.push(self.now.regs[EBP]);
                let frame = self.now.regs[ESP];
                for level in 1..i.kind & 31 {
                    self.push(self.memory.u32(self.now.regs[EBP].wrapping_sub(4 * u32::from(level))));
                }
                if i.kind & 31 > 0 {
                    self.push(frame);
                }
                self.now.regs[EBP] = frame;
                self.now.regs[ESP] = self.now.regs[ESP].wrapping_sub(i.immediate);
            },
            Op::Xchg => {
                let (a, b) = (self.operand(i), self.now.register(reg, size));
                self.set_operand(i, b);
                self.now.set_register(reg, size, a);
            },
            Op::Xadd => {
                let (a, b) = (self.operand(i), self.now.register(reg, size));
                let sum = self.now.alu(0, a, b, size);
                self.now.set_register(reg, size, a);
                self.set_operand(i, sum);
            },
            Op::Cmpxchg => {
                let old = self.operand(i);
                self.now.alu(7, self.now.register(0, size), old, size);
                if self.now.zero == 0 {
                    self.set_operand(i, self.now.register(reg, size));
                } else {
                    self.now.set_register(0, size, old);
                }
            },
            Op::Cmpxchg8b => {
                let address = self.now.address(i);
                let old = self.memory.u64(address);
                let pair = |high: usize, low: usize| {
                    u64::from(self.now.regs[high]) << 32 | u64::from(self.now.regs[low])
                };
                let same = old == pair(EDX, EAX);
                if same {
                    let new = pair(EBX, ECX);
                    // (ecx is the upper half, and ebx the lower one)
                    self.memory.set(address, new.rotate_left(32));
                } else {
                    self.now.regs[EAX] = old as u32;
                    self.now.regs[EDX] = (old >> 32) as u32;
                }
                self.now.zero = u32::from(!same);
            },
            Op::Bt => {
                let bits = 8 << size;
                let place = if i.form == Form::RmImm { i.immediate } else { self.now.register(reg, size) };
                let mask = 1 << (place % bits);
                // In memory, a bit can be further away than the operand is long
                let far = i.memory && i.form != Form::RmImm;
                let mut there = *i;
                if far {
                    let place = if size == 1 { i32::from(place as i16) } else { place as i32 };
                    let elements = place >> if size == 1 { 4 } else { 5 };
                    there.displacement = i.displacement.wrapping_add((elements * (bits as i32 / 8)) as u32);
                }
                let value = self.operand(&there);
                self.now.carry = value & mask != 0;
                match i.kind {
                    0 => (),
                    1 => self.set_operand(&there, value | mask),
                    2 => self.set_operand(&there, value & !mask),
                    _ => self.set_operand(&there, value ^ mask),
                }
            },
            Op::Bsf | Op::Bsr => {
                let value = self.operand(i);
                self.now.zero = value;
                if value != 0 {
                    let place = if i.op == Op::Bsf { value.trailing_zeros() } else { 31 - value.leading_zeros() };
                    self.now.set_register(reg, size, place);
                }
            },
            Op::Bswap => self.now.regs[usize::from(i.rm)] = self.now.regs[usize::from(i.rm)].swap_bytes(),
            Op::Cwde => {
                let value = self.now.register(0, size - 1);
                let value = if size == 2 { value as i16 as u32 } else { value as i8 as u32 };
                self.now.set_register(0, size, value);
            },
            Op::Cdq => {
                let value = self.now.regs[EAX];
                let value = if size == 2 { value as i32 >> 31 } else { i32::from(value as i16 >> 15) };
                self.now.set_register(2, size, value as u32);
            },
            Op::Str => self.string(i),
            Op::Pushad => {
                let registers = self.now.regs;
                for value in &registers[..8] {
                    self.push(*value);
                }
            },
            Op::Popad => {
                for n in (0..8).rev() {
                    let value = self.pop();
                    if n != ESP {
                        self.now.regs[n] = value;
                    }
                }
            },
            Op::Pushfd => self.push(self.now.flags()),
            Op::Popfd => {
                let flags = self.pop();
                self.now.set_flags(flags);
            },
            Op::Lahf => self.now.set_register(4, 0, self.now.low_flags()),
            Op::Sahf => {
                let flags = self.now.flags() & !0xff | self.now.register(4, 0);
                self.now.set_flags(flags);
            },
            Op::Clc => self.now.carry = false,
            Op::Stc => self.now.carry = true,
            Op::Cmc => self.now.carry = !self.now.carry,
            Op::Cld => self.now.backwards = false,
            Op::Std => self.now.backwards = true,
            Op::Jecxz => {
                if self.now.regs[ECX] == 0 {
                    return Flow::Jump(i.immediate)
                }
            },
            Op::Loop => {
                self.now.regs[ECX] = self.now.regs[ECX].wrapping_sub(1);
                let zero = self.now.zero == 0;
                let more = match i.kind {
                    0 => !zero,
                    1 => zero,
                    _ => true,
                };
                if self.now.regs[ECX] != 0 && more {
                    return Flow::Jump(i.immediate)
                }
            },
            Op::Cpuid => self.identify(),
            Op::Rdtsc => {
                let ticks = self.ticks.wrapping_add(self.count);
                self.now.regs[EAX] = ticks as u32;
                self.now.regs[EDX] = (ticks >> 32) as u32;
            },
            Op::LdMxcsr => {
                let value = self.memory.u32(self.now.address(i));
                if !self.memory.has_fault() {
                    self.now.mxcsr = value & 0xffff;
                    return Flow::Mode
                }
            },
            Op::StMxcsr => self.memory.set(self.now.address(i), self.now.mxcsr),
            Op::Fxsave => {
                let mut all = [0; 512];
                all[..160].copy_from_slice(&self.now.fpu.fxsave());
                all[24..28].copy_from_slice(&self.now.mxcsr.to_le_bytes());
                all[28..32].copy_from_slice(&0xffffu32.to_le_bytes());
                for (place, value) in all[160..288].chunks_exact_mut(8).zip(self.now.xmm.iter().flatten()) {
                    place.copy_from_slice(&value.to_le_bytes());
                }
                self.memory.write(self.now.address(i), &all);
            },
            Op::Fxrstor => {
                let all = self.memory.slice(self.now.address(i), 512);
                if all.len() == 512 {
                    self.now.fpu.fxrstor(all);
                    self.now.mxcsr = u32::from_le_bytes(all[24..28].try_into().unwrap()) & 0xffff;
                    for (place, value) in all[160..288].chunks_exact(8).zip(self.now.xmm.iter_mut().flatten()) {
                        *value = u64::from_le_bytes(place.try_into().unwrap());
                    }
                    return Flow::Mode
                }
            },
            Op::Salc => self.now.set_register(0, 0, if self.now.carry { 0xff } else { 0 }),
            Op::Xlat => {
                let address = self.now.regs[EBX].wrapping_add(self.now.register(0, 0));
                self.now.set_register(0, 0, self.memory.u8(address).into());
            },
            Op::Int3 => return Flow::Fault(Fault::Breakpoint),
            Op::X87 => return self.x87(i),
            Op::Sse => return self.sse(i),
        }
        Flow::Next
    }

    /// Multiplications with a result twice as wide, in edx and eax (dx and ax, or ah and al)
    fn multiply(&mut self, i: &Instruction) {
        let size = i.size;
        let (a, b) = (self.now.register(0, size), self.operand(i));
        let bits = 8 << size;
        let signed = |value: u32| match size {
            2 => i64::from(value as i32),
            1 => i64::from(value as i16),
            _ => i64::from(value as i8),
        };
        let (product, wide) = if i.op == Op::MulWide {
            let product = u64::from(a) * u64::from(b);
            (product, product >> bits != 0)
        } else {
            let product = signed(a) * signed(b);
            (product as u64, product != signed(product as u32))
        };
        self.now.carry = wide;
        self.now.overflow = wide;
        if size == 0 {
            self.now.set_register(0, 1, product as u32);
        } else {
            self.now.set_register(0, size, product as u32);
            self.now.set_register(2, size, (product >> bits) as u32);
        }
    }

    fn divide(&mut self, i: &Instruction) -> Flow {
        let size = i.size;
        let bits = 8 << size;
        let divisor = self.operand(i);
        let dividend = if size == 0 {
            u64::from(self.now.register(0, 1))
        } else {
            u64::from(self.now.register(2, size)) << bits | u64::from(self.now.register(0, size))
        };
        if divisor == 0 {
            return Flow::Fault(Fault::DivideByZero)
        }
        let (quotient, rest) = if i.op == Op::Div {
            let (quotient, rest) = (dividend / u64::from(divisor), dividend % u64::from(divisor));
            if quotient >> bits != 0 {
                return Flow::Fault(Fault::DivideOverflow)
            }
            (quotient as u32, rest as u32)
        } else {
            let above = 64 - 2 * bits;
            let dividend = (dividend << above) as i64 >> above;
            let divisor = i64::from((divisor << (32 - bits)) as i32 >> (32 - bits));
            let (quotient, rest) = (dividend.wrapping_div(divisor), dividend.wrapping_rem(divisor));
            let most = (1 << (bits - 1)) - 1;
            if quotient > most || quotient < -most - 1 {
                return Flow::Fault(Fault::DivideOverflow)
            }
            (quotient as u32, rest as u32)
        };
        self.now.set_register(0, size, quotient);
        // (For bytes, ah gets the rest)
        self.now.set_register(if size == 0 { 4 } else { 2 }, size, rest);
        Flow::Next
    }

    /// movs, cmps, stos, lods and scas, maybe repeated
    fn string(&mut self, i: &Instruction) {
        let size = i.size;
        let length = 1u32 << size;
        let step = if self.now.backwards { length.wrapping_neg() } else { length };
        if i.repeat == 0 {
            let before = self.now.regs;
            self.string_element(i.kind, size, step);
            if self.memory.has_fault() {
                self.now.regs = before;
            }
            return
        }
        let times = self.now.regs[ECX];
        let bytes = times as usize * length as usize;
        // Moving and filling much is worth doing at once
        if !self.now.backwards && times > 4 && matches!(i.kind, 4 | 10) {
            let (from, to) = (self.now.regs[ESI], self.now.regs[EDI]);
            let done = if i.kind == 4 {
                // If a later byte's source is overwritten by an earlier one, that has to be seen
                let apart = to <= from || (to - from) as usize >= bytes;
                let possible = apart && self.memory.has(from, bytes) && self.memory.has(to, bytes);
                if possible {
                    self.memory.copy(from, to, bytes);
                    self.now.regs[ESI] = from.wrapping_add(bytes as u32);
                }
                possible
            } else {
                let possible = self.memory.has(to, bytes);
                let value = self.now.regs[EAX].to_le_bytes();
                if possible {
                    let all = self.memory.slice_mut(to, bytes);
                    match size {
                        0 => all.fill(value[0]),
                        1 => all.chunks_exact_mut(2).for_each(|place| place.copy_from_slice(&value[..2])),
                        _ => all.chunks_exact_mut(4).for_each(|place| place.copy_from_slice(&value)),
                    }
                }
                possible
            };
            if done {
                self.now.regs[EDI] = to.wrapping_add(bytes as u32);
                self.now.regs[ECX] = 0;
                return
            }
        }
        let compares = matches!(i.kind, 6 | 14);
        while self.now.regs[ECX] != 0 {
            let before = self.now.regs;
            self.string_element(i.kind, size, step);
            if self.memory.has_fault() {
                // What's done stays done, and it could go on from here
                self.now.regs = before;
                break
            }
            self.now.regs[ECX] -= 1;
            if compares && (self.now.zero == 0) != (i.repeat == 1) {
                break
            }
        }
    }

    fn string_element(&mut self, kind: u8, size: u8, step: u32) {
        let (from, to) = (self.now.regs[ESI], self.now.regs[EDI]);
        match kind {
            4 => self.store(to, size, self.load(from, size)),
            6 => {
                self.now.alu(7, self.load(from, size), self.load(to, size), size);
            },
            10 => self.store(to, size, self.now.regs[EAX]),
            12 => self.now.set_register(0, size, self.load(from, size)),
            _ => {
                self.now.alu(7, self.now.regs[EAX], self.load(to, size), size);
            },
        }
        if matches!(kind, 4 | 6 | 12) {
            self.now.regs[ESI] = from.wrapping_add(step);
        }
        if kind != 12 {
            self.now.regs[EDI] = to.wrapping_add(step);
        }
    }

    /// What cpuid says: an Intel processor that has SSE2, and nothing newer. (Programs then don't try to use anything
    /// that this one lacks.)
    fn identify(&mut self) {
        let (a, b, c, d) = match self.now.regs[EAX] {
            // "GenuineIntel"
            0 => (1, 0x756e_6547, 0x6c65_746e, 0x4965_6e69),
            // x87, time stamps, cmpxchg8b, cmov, fxsave, SSE and SSE2
            1 => (0x06f6, 0, 0, 0x0701_8151),
            _ => (0, 0, 0, 0),
        };
        self.now.regs[EAX] = a;
        self.now.regs[EBX] = b;
        self.now.regs[ECX] = c;
        self.now.regs[EDX] = d;
    }
}
