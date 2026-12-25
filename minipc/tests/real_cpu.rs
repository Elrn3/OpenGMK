//! Compares the processor with the one this runs on, instruction by instruction. The instructions are made up here.
//!
//! Elsewhere (on phones) there's nothing to compare with. There the sums of all the results, which `--nocapture` shows,
//! have to be the same as on a PC.

use minipc::{
    cpu::{Cpu, Fault, Stop, OUTSIDE},
    memory::Memory,
};

/// Everything that an instruction can look at or change
#[repr(C, align(16))]
#[derive(Clone, Copy, PartialEq, Debug)]
struct State {
    regs: [u64; 8],
    flags: u64,
    mxcsr: u32,
    before: u32,
    xmm: [[u64; 2]; 8],
    memory: [u8; 64],
    /// As fnsave stores it
    fpu: [u8; 112],
}

/// Flags that this looks at: carry, parity, zero, sign, overflow
const FLAGS: u64 = 0x8c5;

#[cfg(all(windows, target_arch = "x86_64"))]
extern "system" {
    fn VirtualAlloc(address: *mut u8, size: usize, kind: u32, protect: u32) -> *mut u8;
}

struct RealCpu {
    #[allow(dead_code)]
    code: *mut u8,
}

#[cfg(not(all(windows, target_arch = "x86_64")))]
impl RealCpu {
    fn new() -> Self {
        Self { code: std::ptr::null_mut() }
    }

    fn run(&self, _: &[u8], state: &mut State, ours: &State) {
        *state = *ours;
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
impl RealCpu {
    fn new() -> Self {
        // Memory that can be written and run
        let code = unsafe { VirtualAlloc(std::ptr::null_mut(), 0x1000, 0x3000, 0x40) };
        assert!(!code.is_null());
        Self { code }
    }

    /// Runs one instruction, which may use the memory at esi and edi
    fn run(&self, code: &[u8], state: &mut State, _: &State) {
        let memory = state.memory.as_ptr() as u64;
        let (esi, edi) = (state.regs[6], state.regs[7]);
        state.regs[6] += memory;
        state.regs[7] = if edi < 64 { edi + memory } else { edi };
        unsafe {
            std::ptr::copy_nonoverlapping(code.as_ptr(), self.code, code.len());
            *self.code.add(code.len()) = 0xc3;
            std::arch::asm!(
                "push rbx",
                "push rbp",
                "frstor [r15 + 0x110]",
                "ldmxcsr [r15 + 0x48]",
                "movaps xmm0, [r15 + 0x50]",
                "movaps xmm1, [r15 + 0x60]",
                "movaps xmm2, [r15 + 0x70]",
                "movaps xmm3, [r15 + 0x80]",
                "movaps xmm4, [r15 + 0x90]",
                "movaps xmm5, [r15 + 0xa0]",
                "movaps xmm6, [r15 + 0xb0]",
                "movaps xmm7, [r15 + 0xc0]",
                "push qword ptr [r15 + 0x40]",
                "popfq",
                "mov rax, [r15]",
                "mov rcx, [r15 + 8]",
                "mov rdx, [r15 + 0x10]",
                "mov rbx, [r15 + 0x18]",
                "mov rbp, [r15 + 0x28]",
                "mov rsi, [r15 + 0x30]",
                "mov rdi, [r15 + 0x38]",
                "call r14",
                "mov [r15], rax",
                "mov [r15 + 8], rcx",
                "mov [r15 + 0x10], rdx",
                "mov [r15 + 0x18], rbx",
                "mov [r15 + 0x28], rbp",
                "mov [r15 + 0x30], rsi",
                "mov [r15 + 0x38], rdi",
                "pushfq",
                "pop qword ptr [r15 + 0x40]",
                "cld",
                "movaps [r15 + 0x50], xmm0",
                "movaps [r15 + 0x60], xmm1",
                "movaps [r15 + 0x70], xmm2",
                "movaps [r15 + 0x80], xmm3",
                "movaps [r15 + 0x90], xmm4",
                "movaps [r15 + 0xa0], xmm5",
                "movaps [r15 + 0xb0], xmm6",
                "movaps [r15 + 0xc0], xmm7",
                "stmxcsr [r15 + 0x48]",
                "ldmxcsr [r15 + 0x4c]",
                "fnsave [r15 + 0x110]",
                "pop rbp",
                "pop rbx",
                in("r14") self.code,
                in("r15") state,
                out("rax") _, out("rcx") _, out("rdx") _, out("rsi") _, out("rdi") _,
                out("xmm0") _, out("xmm1") _, out("xmm2") _, out("xmm3") _,
                out("xmm4") _, out("xmm5") _, out("xmm6") _, out("xmm7") _,
                out("st(0)") _, out("st(1)") _, out("st(2)") _, out("st(3)") _,
                out("st(4)") _, out("st(5)") _, out("st(6)") _, out("st(7)") _,
            );
        }
        // Addresses as places in the memory again
        for (n, old) in [(6, esi), (7, edi)] {
            let value = state.regs[n];
            if old < 64 && value.wrapping_sub(memory).wrapping_add(64) < 256 {
                state.regs[n] = value.wrapping_sub(memory);
            }
        }
        for value in &mut state.regs {
            *value &= 0xffff_ffff;
        }
    }
}

const CODE: u32 = 0x2_0000;
const DATA: u32 = 0x3_0000;
const IMAGE: u32 = 0x4_0000;

/// Runs one in ours
fn run_ours(cpu: &mut Cpu, start: u32, code: &[u8], state: &mut State, slowly: bool) -> Stop {
    let mut all = vec![0xdd, 0x25];
    all.extend(IMAGE.to_le_bytes());
    all.extend(code);
    // Flags that are looked at afterwards have to be right
    all.push(0x9c);
    all.extend([0xdd, 0x35]);
    all.extend(IMAGE.to_le_bytes());
    all.push(0xe9);
    all.extend(OUTSIDE.start.wrapping_sub(start + all.len() as u32 + 4).to_le_bytes());
    cpu.memory.write(start, &all);
    cpu.memory.write(DATA, &state.memory);
    cpu.memory.write(IMAGE, &state.fpu);
    cpu.slowly = slowly;
    let now = &mut cpu.now;
    for n in 0..8 {
        now.regs[n] = state.regs[n] as u32;
    }
    now.regs[4] = 0x5_0000;
    now.regs[6] = DATA + state.regs[6] as u32;
    let edi = state.regs[7] as u32;
    now.regs[7] = if edi < 64 { DATA + edi } else { edi };
    now.set_flags(state.flags as u32);
    now.xmm = state.xmm;
    now.mxcsr = state.mxcsr;
    now.eip = start;
    let stop = cpu.run();
    let now = &cpu.now;
    let esp = now.regs[4];
    for n in 0..8 {
        state.regs[n] = now.regs[n].into();
    }
    state.regs[4] = 0;
    for (n, old) in [(6, 0), (7, edi)] {
        let place = now.regs[n].wrapping_sub(DATA);
        if old < 64 && place.wrapping_add(64) < 256 {
            // (64-bit ones, to be the same as the real one's when it's before the memory)
            state.regs[n] = place.into();
        }
    }
    state.flags = cpu.memory.u32(esp).into();
    state.xmm = now.xmm;
    state.mxcsr = now.mxcsr;
    state.memory.copy_from_slice(cpu.memory.slice(DATA, 64));
    state.fpu[..108].copy_from_slice(cpu.memory.slice(IMAGE, 108));
    stop
}

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: u64) -> u64 {
        (self.next() >> 33) % n
    }

    fn pick<T: Copy>(&mut self, all: &[T]) -> T {
        all[self.below(all.len() as u64) as usize]
    }

    /// Whole numbers, often ones where something special happens
    fn u32(&mut self) -> u32 {
        const EDGES: [u32; 12] =
            [0, 1, 0x7f, 0x80, 0xff, 0x100, 0x7fff, 0x8000, 0xffff, 0x7fff_ffff, 0x8000_0000, u32::MAX];
        let near = self.pick(&EDGES);
        match self.below(4) {
            0 => near,
            1 => near.wrapping_add(self.below(5) as u32).wrapping_sub(2),
            2 => (self.next() as u32) >> self.below(32),
            _ => self.next() as u32,
        }
    }

    fn f32(&mut self) -> u32 {
        match self.below(16) {
            0 => self.pick(&[0, 1 << 31, 0x7f80_0000, 0xff80_0000, 0x7fc0_1234, 0xffc0_0000, 0x7f80_1234, 0xffa0_0001]),
            1 => self.next() as u32 & 0x807f_ffff,
            2 => self.next() as u32,
            3 => (self.below(2000) as f32 / 2.0 - 500.0).to_bits(),
            4 => self.next() as u32 & 0x81ff_ffff | 0x3f00_0000,
            _ => self.next() as u32 & 0x8fff_ffff | 0x3800_0000,
        }
    }

    fn f64(&mut self) -> u64 {
        match self.below(16) {
            0 => self.pick(&[
                0,
                1 << 63,
                0x7ff0_0000_0000_0000,
                0xfff0_0000_0000_0000,
                0x7ff8_0000_0000_1234,
                0xfff8_0000_0000_0000,
                0x7ff0_0000_0000_1234,
                0xfff4_0000_0000_0001,
            ]),
            1 => self.next() & 0x800f_ffff_ffff_ffff,
            2 => self.next(),
            3 => (self.below(20000) as f64 / 4.0 - 2500.0).to_bits(),
            4 => f64::from(f32::from_bits(self.f32())).to_bits(),
            5 => self.next() & 0x81ff_ffff_ffff_ffff | 0x3700_0000_0000_0000,
            _ => self.next() & 0x80ff_ffff_ffff_ffff | 0x3f80_0000_0000_0000,
        }
    }

    fn f80(&mut self) -> [u8; 10] {
        let (mantissa, head) = match self.below(8) {
            0 => {
                let (mantissa, exponent) = self.pick(&[
                    (0, 0),
                    (1 << 63, 0x7fff),
                    (3 << 62, 0x7fff),
                    (3 << 62 | 77, 0x7fff),
                    (1 << 63 | 99, 0x7fff),
                    (1 << 63, 0x3fff),
                    (1 << 30, 0),
                    (u64::MAX, 0x7ffe),
                ]);
                (mantissa, exponent | (self.next() & 0x8000) as u16)
            },
            1 => (self.next() | 1 << 63, self.next() as u16 & 0x8fff | 0x3000),
            2 => (self.next() | 1 << 63, self.next() as u16 & 0x803f | 0x3fe0),
            kind => {
                let value = if kind < 5 { f64::from(f32::from_bits(self.f32())) } else { f64::from_bits(self.f64()) };
                let exact = minipc::cpu::float80::F80::from_f64(value);
                (exact.mantissa, exact.head)
            },
        };
        let mut bytes = [0; 10];
        bytes[..8].copy_from_slice(&mantissa.to_le_bytes());
        bytes[8..].copy_from_slice(&u16::to_le_bytes(head));
        bytes
    }

    fn state(&mut self) -> State {
        let mut state = State {
            regs: std::array::from_fn(|_| self.u32().into()),
            flags: 0x202 | self.next() & FLAGS,
            mxcsr: 0x1f80,
            before: 0x1f80,
            xmm: [[0; 2]; 8],
            memory: [0; 64],
            fpu: [0; 112],
        };
        state.regs[4] = 0;
        state.regs[6] = 0;
        // (Less would mean a place in the memory)
        state.regs[7] |= 0x40;
        let mut vector = || match self.below(3) {
            0 => {
                let v: [u64; 4] = std::array::from_fn(|_| self.f32().into());
                [v[0] | v[1] << 32, v[2] | v[3] << 32]
            },
            1 => [self.f64(), self.f64()],
            _ => {
                let v: [u64; 4] = std::array::from_fn(|_| self.u32().into());
                [v[0] | v[1] << 32, v[2] | v[3] << 32]
            },
        };
        for value in &mut state.xmm {
            *value = vector();
        }
        for place in state.memory.chunks_exact_mut(16) {
            let value = vector();
            place[..8].copy_from_slice(&value[0].to_le_bytes());
            place[8..].copy_from_slice(&value[1].to_le_bytes());
        }
        // The x87 with one free register, so that something can be loaded
        let top = self.below(8) as u16;
        let control: u16 = 0x7f | self.pick(&[0, 2, 2, 2, 3]) << 8 | self.pick(&[0, 0, 0, 1, 2, 3]) << 10;
        state.fpu[..2].copy_from_slice(&control.to_le_bytes());
        state.fpu[4..6].copy_from_slice(&(top << 11 | self.next() as u16 & 0x4500).to_le_bytes());
        state.fpu[8..10].copy_from_slice(&(3u16 << (2 * ((top + 7) & 7))).to_le_bytes());
        for n in 0..8 {
            state.fpu[28 + 10 * n..38 + 10 * n].copy_from_slice(&self.f80());
        }
        state
    }
}

/// What's left of a state after taking away what the real one doesn't define
fn defined(mut state: State, flags: u64) -> State {
    state.flags &= flags;
    // What went wrong in calculations isn't kept
    state.mxcsr &= !0x3f;
    state.before = 0;
    let status = u16::from_le_bytes([state.fpu[4], state.fpu[5]]) & 0x7d00;
    state.fpu[4..6].copy_from_slice(&status.to_le_bytes());
    // Nor which registers are free, or where the last instruction was
    state.fpu[6..28].fill(0);
    state.fpu[2..4].fill(0);
    state.fpu[108..].fill(0);
    state
}

/// What's different, and what it was before
fn differences(before: &State, ours: &State, wanted: &State) -> String {
    let mut all = format!("mxcsr {:x}, control {:02x?}, ", before.mxcsr, &before.fpu[..6]);
    for n in 0..8 {
        if ours.regs[n] != wanted.regs[n] {
            all += &format!("r{} {:x} -> {:x} not {:x}, ", n, before.regs[n], ours.regs[n], wanted.regs[n]);
        }
        if ours.xmm[n] != wanted.xmm[n] {
            all += &format!("x{} {:x?} -> {:x?} not {:x?}, ", n, before.xmm[n], ours.xmm[n], wanted.xmm[n]);
        }
        let at = 28 + 10 * n..38 + 10 * n;
        if ours.fpu[at.clone()] != wanted.fpu[at.clone()] {
            all += &format!("st{} {:02x?} not {:02x?}, ", n, &ours.fpu[at.clone()], &wanted.fpu[at]);
        }
    }
    if ours.flags != wanted.flags {
        all += &format!("flags {:x} -> {:x} not {:x}, ", before.flags, ours.flags, wanted.flags);
    }
    if ours.fpu[..28] != wanted.fpu[..28] {
        all += &format!("fpu {:02x?} not {:02x?}, ", &ours.fpu[..6], &wanted.fpu[..6]);
    }
    if ours.memory != wanted.memory {
        all += &format!("memory {:02x?} not {:02x?}, ", ours.memory, wanted.memory);
    }
    all + &format!("with xmm {:x?} memory {:02x?} st {:02x?}", before.xmm, &before.memory[..16], &before.fpu[28..48])
}

/// Runs many of these in both, with random operands. Returns how many there were of each.
fn compare(
    seed: u64,
    times: u32,
    mut make: impl FnMut(&mut Random, &mut State) -> Option<(Vec<u8>, u64)>,
) -> std::collections::BTreeMap<String, u32> {
    // Other numbers, and more of them, if asked for
    let number = |name| std::env::var(name).ok().and_then(|v: String| v.parse::<u64>().ok());
    let seed = seed ^ number("SEED").unwrap_or(0).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    let times = times * number("TIMES").unwrap_or(1) as u32;
    let mut random = Random(seed);
    let real = RealCpu::new();
    let mut cpu = Cpu::new(Memory::new());
    let mut counts = std::collections::BTreeMap::new();
    let mut sum = 0xcbf2_9ce4_8422_2325u64;
    let mut wrong = std::collections::BTreeMap::<String, u32>::new();
    for n in 0..times {
        // Always somewhere else, because code that has been run already isn't looked at again
        let start = CODE + n % 512 * 64;
        if start == CODE {
            cpu.forget_code();
        }
        let before = random.state();
        let mut before = before;
        let Some((code, flags)) = make(&mut random, &mut before) else { continue };
        let name = code.iter().take(4).map(|b| format!("{:02x}", b)).collect::<Vec<_>>().join(" ");
        let (mut fast, mut slow) = (before, before);
        let stop = run_ours(&mut cpu, start, &code, &mut fast, false);
        if let Stop::Fault(Fault::DivideByZero | Fault::DivideOverflow | Fault::Instruction) = stop {
            continue
        }
        assert_eq!(stop, Stop::Outside(OUTSIDE.start), "{}", name);
        run_ours(&mut cpu, start, &code, &mut slow, true);
        let mut wanted = before;
        real.run(&code, &mut wanted, &fast);
        *counts.entry(name.clone()).or_default() += 1;
        let (fast, slow, wanted) = (defined(fast, flags), defined(slow, flags), defined(wanted, flags));
        let numbers = fast.regs.iter().chain(fast.xmm.iter().flatten()).chain([&fast.flags]).copied();
        let bytes = fast.memory.chunks(8).chain(fast.fpu.chunks(8)).map(|b| u64::from_le_bytes(b.try_into().unwrap()));
        for number in numbers.chain(bytes) {
            sum = (sum ^ number).wrapping_mul(0x100_0000_01b3).rotate_left(17);
        }
        for (kind, ours) in [("fast", fast), ("slow", slow)] {
            if ours != wanted {
                let times = wrong.entry(format!("{} {}", kind, name)).or_default();
                *times += 1;
                if *times == 1 && wrong.len() < 40 {
                    println!("{} {}: {}", kind, name, differences(&before, &ours, &wanted));
                }
            }
        }
    }
    println!("sum of {} results: {:016x}", counts.values().sum::<u32>(), sum);
    assert!(wrong.is_empty(), "wrong: {:?}", wrong);
    counts
}

/// The byte with the operands: registers, or memory at esi
fn operands(random: &mut Random, reg: u8, registers: &[u8], memory: bool) -> u8 {
    if memory && random.below(3) == 0 {
        reg << 3 | 6
    } else {
        0xc0 | reg << 3 | random.pick(registers)
    }
}

#[test]
fn whole_numbers() {
    // Not esp, which the real one needs
    const WIDE: [u8; 6] = [0, 1, 2, 3, 5, 7];
    const BYTES: [u8; 8] = [0, 1, 2, 3, 4, 5, 6, 7];
    const ALL: u64 = FLAGS;
    const CARRY: u64 = 1;
    const OVERFLOW: u64 = 0x800;
    const ZERO: u64 = 0x40;
    let counts = compare(0x1234_5678_9abc_def1, 600_000, |random, state| {
        let half = random.below(4) == 0;
        let byte = random.below(2) == 0;
        let w = u8::from(!byte);
        let size = match (byte, half) {
            (true, _) => 1,
            (_, true) => 2,
            _ => 4,
        };
        let registers: &[u8] = if byte { &BYTES } else { &WIDE };
        let mut reg = random.pick(registers);
        let mut code = Vec::new();
        if half {
            code.push(0x66);
        }
        let number = |random: &mut Random, size: usize| random.u32().to_le_bytes()[..size].to_vec();
        let mut flags = ALL;
        match random.below(24) {
            0..=3 => {
                let kind = random.below(8) as u8;
                match random.below(4) {
                    0 | 1 => {
                        code.push(kind << 3 | (random.below(2) as u8) << 1 | w);
                        code.push(operands(random, reg, registers, true));
                    },
                    2 => {
                        code.push(kind << 3 | 4 | w);
                        code.extend(number(random, size));
                    },
                    _ => {
                        let short = !byte && random.below(2) == 0;
                        code.push(if short { 0x83 } else { 0x80 | w });
                        code.push(operands(random, kind, registers, true));
                        code.extend(number(random, if short { 1 } else { size }));
                    },
                }
            },
            4 => {
                code.push(random.pick(&[0x84, 0x86, 0x88, 0x8a]) | w);
                code.push(operands(random, reg, registers, true));
            },
            5 => {
                if random.below(2) == 0 {
                    code.push(0xa8 | w);
                } else {
                    code.push(0xf6 | w);
                    code.push(operands(random, 0, registers, true));
                }
                code.extend(number(random, size));
            },
            6 => {
                code.push(0xb0 | w << 3 | reg);
                code.extend(number(random, size));
            },
            7..=9 => {
                let kind = random.below(8) as u8;
                let by = match random.below(3) {
                    0 => {
                        code.push(0xd0 | w);
                        code.push(operands(random, kind, registers, true));
                        1
                    },
                    1 => {
                        code.push(0xc0 | w);
                        code.push(operands(random, kind, registers, true));
                        let by = random.below(34) as u8;
                        code.push(by);
                        by & 31
                    },
                    _ => {
                        let by = random.below(40) as u64;
                        state.regs[1] = state.regs[1] & !0xff | by;
                        code.push(0xd2 | w);
                        code.push(operands(random, kind, registers, true));
                        by as u8 & 31
                    },
                };
                if by > 1 {
                    flags &= !OVERFLOW;
                }
                if kind >= 4 && by as usize >= 8 * size {
                    flags &= !CARRY;
                }
            },
            10 | 11 => {
                let kind = 2 + random.below(6) as u8;
                code.push(0xf6 | w);
                code.push(operands(random, kind, registers, true));
                flags = [ALL, ALL, CARRY | OVERFLOW, CARRY | OVERFLOW, 0, 0][usize::from(kind - 2)];
                if kind >= 6 && random.below(3) > 0 {
                    // Mostly ones that can be divided
                    state.regs[2] = if kind == 6 { 0 } else { (state.regs[0] as i32 >> 31) as u32 as u64 };
                }
            },
            12 => {
                code.push(0xfe | w);
                code.push(operands(random, random.0 as u8 & 1, registers, true));
            },
            13 => {
                code.clear();
                code.push(random.pick(&[0x98, 0x99, 0x9e, 0x9f, 0xf5, 0xf8, 0xf9, 0x90]));
                if code[0] & 0xfe == 0x98 && half {
                    code.insert(0, 0x66);
                }
                state.flags &= !0x10;
            },
            _ if byte && random.below(2) == 0 => {
                code.clear();
                code.push(0x0f);
                match random.below(3) {
                    0 => {
                        code.push(0x90 | random.below(16) as u8);
                        code.push(operands(random, 0, &BYTES, true));
                    },
                    1 => {
                        code.push(0xb0);
                        code.push(operands(random, reg, &BYTES, true));
                        if random.below(2) == 0 {
                            state.regs[usize::from(reg & 3)] = state.regs[0];
                        }
                    },
                    _ => {
                        code.push(0xc0);
                        code.push(operands(random, reg, &BYTES, true));
                    },
                }
            },
            choice => {
                reg = random.pick(&WIDE);
                match choice {
                    14 => {
                        code.extend([0x0f, 0x40 | random.below(16) as u8]);
                        code.push(operands(random, reg, &WIDE, true));
                    },
                    15 | 16 => {
                        flags = CARRY | ZERO;
                        if random.below(2) == 0 {
                            code.extend([0x0f, random.pick(&[0xa3, 0xab, 0xb3, 0xbb])]);
                            // In memory, the bit may be outside of the operand
                            state.regs[usize::from(reg)] &= 0xff;
                            code.push(operands(random, reg, &WIDE, true));
                        } else {
                            code.extend([0x0f, 0xba]);
                            code.push(operands(random, 4 + random.0 as u8 % 4, &WIDE, true));
                            code.push(random.0 as u8);
                        }
                    },
                    17 => {
                        let by = random.below(if half { 17 } else { 32 }) as u8;
                        let kind = random.pick(&[0xa4, 0xac]);
                        if random.below(2) == 0 {
                            code.extend([0x0f, kind]);
                            code.push(operands(random, reg, &WIDE, true));
                            code.push(by);
                        } else {
                            state.regs[1] = state.regs[1] & !0xff | u64::from(by);
                            code.extend([0x0f, kind | 1]);
                            code.push(operands(random, reg, &WIDE, true));
                        }
                        if by > 1 {
                            flags &= !OVERFLOW;
                        }
                    },
                    18 | 19 => {
                        flags = CARRY | OVERFLOW;
                        match random.below(3) {
                            0 => {
                                code.extend([0x0f, 0xaf]);
                                code.push(operands(random, reg, &WIDE, true));
                            },
                            1 => {
                                code.push(0x69);
                                code.push(operands(random, reg, &WIDE, true));
                                code.extend(number(random, if half { 2 } else { 4 }));
                            },
                            _ => {
                                code.push(0x6b);
                                code.push(operands(random, reg, &WIDE, true));
                                code.push(random.0 as u8);
                            },
                        }
                    },
                    20 => {
                        code.extend([0x0f, random.pick(&[0xb1, 0xc1])]);
                        code.push(operands(random, reg, &WIDE, true));
                        if random.below(2) == 0 {
                            state.regs[usize::from(reg)] = state.regs[0];
                        }
                    },
                    21 => {
                        let from = random.pick(&[0xb6, 0xb7, 0xbe, 0xbf]);
                        code.extend([0x0f, from]);
                        let registers: &[u8] = if from & 1 == 0 { &BYTES } else { &WIDE };
                        code.push(operands(random, reg, registers, true));
                    },
                    22 => {
                        flags = ZERO;
                        code.extend([0x0f, random.pick(&[0xbc, 0xbd])]);
                        code.push(operands(random, reg, &WIDE, true));
                    },
                    _ => {
                        code.clear();
                        if random.below(2) == 0 {
                            code.extend([0x0f, 0xc8 | reg]);
                        } else {
                            // cmpxchg8b
                            flags = ZERO;
                            code.extend([0x0f, 0xc7, 0x0e]);
                            if random.below(2) == 0 {
                                state.memory[..4].copy_from_slice(&(state.regs[0] as u32).to_le_bytes());
                                state.memory[4..8].copy_from_slice(&(state.regs[2] as u32).to_le_bytes());
                            }
                        }
                    },
                }
            },
        }
        // (Less would mean a place in the memory)
        (state.regs[7] >= 64).then_some((code, flags))
    });
    assert!(counts.len() > 5000, "{}", counts.len());
}

#[test]
fn strings() {
    compare(0x1357_9bdf_1234_5678, 60_000, |random, state| {
        let kind = random.pick(&[0xa4, 0xa6, 0xaa, 0xac, 0xae]);
        state.regs[6] = 0;
        state.regs[7] = 32 + random.below(4);
        state.regs[1] = random.below(7);
        if random.below(2) == 0 {
            // Often the same for a while
            let (from, to) = state.memory.split_at_mut(32);
            to.copy_from_slice(from);
            state.memory.copy_within(0..16, 32);
        }
        let mut code = Vec::new();
        if random.below(4) == 0 {
            code.push(0x66);
        }
        if random.below(4) > 0 {
            let compares = matches!(kind, 0xa6 | 0xae);
            code.push(if compares { random.pick(&[0xf2, 0xf3]) } else { 0xf3 });
        }
        code.push(kind | random.below(2) as u8);
        Some((code, FLAGS))
    });
}

#[test]
fn sse() {
    const EIGHT: [u8; 8] = [0, 1, 2, 3, 4, 5, 6, 7];
    let counts = compare(0x0f1e_2d3c_4b5a_6978, 900_000, |random, state| {
        let opcode = random.pick(&[
            0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x28, 0x29, 0x2a, 0x2c, 0x2d, 0x2e, 0x2f, 0x50, 0x51, 0x54,
            0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x5b, 0x5c, 0x5d, 0x5e, 0x5f, 0x60, 0x61, 0x62, 0x63, 0x64, 0x65, 0x66,
            0x67, 0x68, 0x69, 0x6a, 0x6b, 0x6c, 0x6d, 0x6e, 0x6f, 0x70, 0x71, 0x72, 0x73, 0x74, 0x75, 0x76, 0x7e, 0x7f,
            0xc2, 0xc4, 0xc5, 0xc6, 0xd1, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xdb, 0xdc, 0xdd, 0xde,
            0xdf, 0xe0, 0xe1, 0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xeb, 0xec, 0xed, 0xee, 0xef, 0xf1,
            0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf8, 0xf9, 0xfa, 0xfb, 0xfc, 0xfd, 0xfe,
        ]);
        let prefix = random.below(4);
        // Which prefixes there are for each, without the older ones that use the x87's registers
        let floats = matches!(opcode, 0x10 | 0x11 | 0x51 | 0x58..=0x5a | 0x5c..=0x5f | 0xc2);
        let exists = match (opcode, prefix) {
            _ if floats => true,
            (0x12..=0x17 | 0x28 | 0x29 | 0x2e | 0x2f | 0x50 | 0x54..=0x57 | 0xc6, 0 | 1) => true,
            (0x2a | 0x2c | 0x2d, 2 | 3) => true,
            (0x5b, 0..=2) => true,
            (0x6f | 0x7f, 1 | 2) => true,
            (0x7e, 1 | 2) => true,
            (0x70, 1..=3) => true,
            (0xe6, 1..=3) => true,
            (0x12..=0x17 | 0x28 | 0x29 | 0x2a..=0x2f | 0x50 | 0x54..=0x57 | 0x5b | 0xc6, _) => false,
            (_, 1) => true,
            _ => false,
        };
        if !exists {
            return None
        }
        // How it rounds, and whether tiny numbers count as zero
        if random.below(3) == 0 {
            state.mxcsr |= (random.below(4) as u32) << 13 | random.pick(&[0, 0, 0x40, 0x8000, 0x8040]);
        }
        let mut code = [vec![], vec![0x66], vec![0xf3], vec![0xf2]][prefix as usize].clone();
        code.extend([0x0f, opcode]);
        let reg = random.below(8) as u8;
        let whole = [0u8, 1, 2, 3, 5, 7];
        let memory_only = matches!((opcode, prefix), (0x13 | 0x17 | 0xe7, _) | (0x12 | 0x16, 1));
        let registers_only = matches!(opcode, 0x50 | 0x71..=0x73 | 0xc5 | 0xd7);
        let byte = match opcode {
            0x2c | 0x2d | 0x50 | 0xc5 | 0xd7 => operands(random, whole[usize::from(reg % 6)], &EIGHT, !registers_only),
            0x2a | 0x6e | 0x7e if prefix != 2 || opcode == 0x2a => operands(random, reg, &whole, true),
            0xc4 => operands(random, reg, &whole, true),
            0x71..=0x73 => {
                let kind = random.pick(if opcode == 0x73 { &[2, 3, 6, 7] } else { &[2, 4, 6] });
                operands(random, kind, &EIGHT, false)
            },
            _ if memory_only => reg << 3 | 6,
            _ => operands(random, reg, &EIGHT, true),
        };
        code.push(byte);
        match opcode {
            0x70 | 0xc4..=0xc6 => code.push(random.next() as u8),
            0x71..=0x73 => code.push(random.below(70) as u8),
            0xc2 => code.push(random.below(8) as u8),
            _ => (),
        }
        if matches!(opcode, 0xd1..=0xd3 | 0xe1 | 0xe2 | 0xf1..=0xf3) {
            // Shifts by sensible distances
            let by = random.below(70);
            state.xmm[usize::from(byte & 7)][0] = by;
            if byte >> 6 == 0 {
                state.memory[..8].copy_from_slice(&by.to_le_bytes());
            }
        }
        Some((code, FLAGS))
    });
    assert!(counts.len() > 5000, "{}", counts.len());
}

#[test]
fn x87() {
    let counts = compare(0x2468_ace0_1357_9bdf, 900_000, |random, _| {
        let escape = 0xd8 | random.below(8) as u8;
        let byte = if random.below(3) == 0 {
            // Memory at esi. (Not the ones that load or store everything.)
            let reg = random.below(8) as u8;
            match (escape, reg) {
                (0xd9, 4 | 6) | (0xdd, 4..=6) | (0xdb, 4 | 6) | (0xd9, 1) => return None,
                // Decimal numbers from random bytes aren't any
                (0xdf, 4) => return None,
                (0xd9, 5) => return None,
                _ => (),
            }
            reg << 3 | 6
        } else {
            let byte = 0xc0 | random.below(64) as u8;
            match (escape, byte) {
                // The functions that aren't exactly the same in every processor
                (0xd9, 0xf0..=0xf3 | 0xf9 | 0xfb | 0xfe | 0xff) => return None,
                // Free registers aren't kept
                (0xdd, 0xc0..=0xc7) | (0xdf, 0xc0..=0xc7) => return None,
                (0xd9, 0xe0..) | (0xdb, 0xe0..=0xe7) => (),
                // The free one
                _ if byte & 7 == 7 => return None,
                _ => (),
            }
            byte
        };
        Some((vec![escape, byte], FLAGS))
    });
    assert!(counts.len() > 300, "{}", counts.len());
}
