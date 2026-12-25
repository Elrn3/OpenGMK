//! Exceptions: the ones that programs raise themselves, and those for mistakes such as using a bad address.
//!
//! Every thread has a list of handlers on its stack, which its block leads to. They're asked one after the other, from
//! the innermost on, whether they want to handle the exception. One that does it calls RtlUnwind, so that the ones
//! further in can clean up, and then goes on somewhere in its own function.

use super::{functions, threads::block::EXCEPTIONS, Event, Pc, Reply, Then};
use crate::{
    cpu::{Context, Fault, EAX, EBP, EBX, ECX, EDI, EDX, ESI, ESP, FS},
    memory::LOWEST,
};

/// In a record's flags
const NOT_CONTINUABLE: u32 = 1;
const UNWINDING: u32 = 2;
const EXIT_UNWIND: u32 = 4;

/// How long a record and a context are, with some room in between
const RECORD: u32 = 0x60;
const CONTEXT: u32 = 0x2d0;

const ACCESS_VIOLATION: u32 = 0xc000_0005;
const UNWIND: u32 = 0xc000_0027;
/// What Visual C++ raises for `throw`
const CPP_EXCEPTION: u32 = 0xe06d_7363;

/// Where the registers are in a context, in the order of `Context::regs`
const PLACES: [(u32, usize); 8] =
    [(0xb0, EAX), (0xac, ECX), (0xa8, EDX), (0xa4, EBX), (0xc4, ESP), (0xb4, EBP), (0xa0, ESI), (0x9c, EDI)];
const EIP: u32 = 0xb8;
const FLAGS: u32 = 0xc0;

impl Pc {
    fn new_record(&mut self, at: u32, code: u32, flags: u32, address: u32, information: &[u32]) {
        let memory = &mut self.cpu.memory;
        memory.fill(at, 0x50, 0);
        for (offset, value) in [(0, code), (4, flags), (12, address), (16, information.len() as u32)] {
            memory.set(at + offset, value);
        }
        for (n, &value) in (0..).zip(information) {
            memory.set(at + 20 + 4 * n, value);
        }
    }

    /// The processor stopped at something that it can't do
    pub(super) fn fault(&mut self, fault: Fault) {
        let (code, information) = match fault {
            Fault::Memory(address) if address == self.cpu.now.eip => (ACCESS_VIOLATION, vec![8, address]),
            Fault::Memory(address) => (ACCESS_VIOLATION, vec![0, address]),
            Fault::DivideByZero => (0xc000_0094, vec![]),
            Fault::DivideOverflow => (0xc000_0095, vec![]),
            Fault::Instruction => (0xc000_001d, vec![]),
            Fault::Breakpoint => (0x8000_0003, vec![]),
        };
        let esp = self.cpu.now.regs[ESP];
        let record = (esp & !15).wrapping_sub(RECORD);
        self.new_record(record, code, 0, self.cpu.now.eip, &information);
        if self.cpu.memory.take_fault().is_some() {
            // There's not even a stack
            self.event = Some(Event::Stopped(self.describe_exception(record)));
            return
        }
        let context = self.cpu.now.clone();
        self.dispatch(record, context, record);
    }

    /// A Windows function was given an address that doesn't lead anywhere
    pub(super) fn bad_address(&mut self, address: u32, esp: u32) -> Reply {
        let record = (esp & !15).wrapping_sub(RECORD);
        self.new_record(record, ACCESS_VIOLATION, 0, self.cpu.now.eip, &[0, address]);
        Reply::Raise(record)
    }

    /// Raises an exception as if by the function that was called with its return address at `esp`
    pub(super) fn raise(&mut self, record: u32, esp: u32, arguments: u8) {
        let mut context = self.cpu.now.clone();
        // If a handler lets it go on, that's after the call
        context.eip = self.cpu.memory.u32(esp);
        context.regs[ESP] = esp + 4 + 4 * u32::from(arguments);
        self.dispatch(record, context, record.min(esp));
    }

    /// Asks the handlers. Everything from `below` on is in use on the stack.
    fn dispatch(&mut self, record: u32, context: Context, below: u32) {
        if self.verbose || self.trace {
            let text = self.describe_exception(record);
            self.log(format_args!("{}", text));
        }
        let at = (below & !15) - CONTEXT;
        self.write_context(at, &context);
        let first = self.cpu.memory.u32(self.cpu.now.regs[FS] + EXCEPTIONS);
        let reply = self.next_handler(record, at, first, context);
        let reply = match self.cpu.memory.take_fault() {
            Some(_) => Reply::End(Event::Stopped(self.describe_exception(record))),
            None => reply,
        };
        self.answer(reply, at - 16, 0);
    }

    fn next_handler(&mut self, record: u32, at: u32, handler: u32, context: Context) -> Reply {
        const CONTINUE: u32 = 0;
        if !self.is_handler(handler) {
            return self.unhandled(record, at, context)
        }
        let function = self.cpu.memory.u32(handler + 4);
        // (The last one is for handlers that raise exceptions themselves)
        let arguments = vec![record, handler, at, at - 8];
        Reply::Call(
            function,
            arguments,
            Box::new(move |pc, result| {
                if result == CONTINUE {
                    return pc.go_on(at, context)
                }
                let next = pc.cpu.memory.u32(handler);
                pc.next_handler(record, at, next, context)
            }),
        )
    }

    /// Whether there's a handler at this address. The list ends with an address that's nowhere.
    fn is_handler(&self, address: u32) -> bool {
        address >= LOWEST && self.cpu.memory.has(address, 8) && address % 4 == 0
    }

    /// Lets the thread go on with the registers from a context that a handler may have changed
    fn go_on(&mut self, at: u32, mut context: Context) -> Reply {
        for (place, n) in PLACES {
            context.regs[n] = self.cpu.memory.u32(at + place);
        }
        context.eip = self.cpu.memory.u32(at + EIP);
        context.set_flags(self.cpu.memory.u32(at + FLAGS));
        self.cpu.now = context;
        Reply::Resume
    }

    fn write_context(&mut self, at: u32, context: &Context) {
        let saved = context.fpu.fxsave();
        let memory = &mut self.cpu.memory;
        memory.fill(at, 0x2cc, 0);
        // Everything is in there
        memory.set(at, 0x1_003fu32);
        for (place, n) in PLACES {
            memory.set(at + place, context.regs[n]);
        }
        memory.set(at + EIP, context.eip);
        memory.set(at + FLAGS, context.flags());
        for (place, value) in [(0x1c, u32::from(context.fpu.control())), (0x90, 0x53), (0x94, 0x2b), (0x98, 0x2b)] {
            memory.set(at + place, value);
        }
        memory.set(at + 0xbc, 0x23u32);
        memory.set(at + 0xc8, 0x2bu32);
        memory.write(at + 0xcc, &saved);
        memory.set(at + 0xcc + 24, context.mxcsr);
        for (n, value) in (0..).zip(&context.xmm) {
            memory.set(at + 0xcc + 160 + 16 * n, value[0]);
            memory.set(at + 0xcc + 168 + 16 * n, value[1]);
        }
    }

    /// No handler wanted it
    fn unhandled(&mut self, record: u32, at: u32, context: Context) -> Reply {
        const GO_ON: u32 = u32::MAX;
        let text = self.describe_exception(record);
        let filter = self.exception_filter;
        if filter == 0 || self.in_filter {
            return Reply::End(Event::Stopped(text))
        }
        self.in_filter = true;
        let pointers = at - 16;
        self.cpu.memory.set(pointers, record);
        self.cpu.memory.set(pointers + 4, at);
        // (Below that, so that it isn't overwritten)
        self.cpu.now.regs[ESP] = pointers - 16;
        self.log(format_args!("{}", text));
        Reply::Call(
            filter,
            vec![pointers],
            Box::new(move |pc, result| {
                pc.in_filter = false;
                if result == GO_ON { pc.go_on(at, context) } else { Reply::End(Event::Stopped(text)) }
            }),
        )
    }

    /// Tells the handlers up to `target` that they're not needed any more, and takes them off the list
    fn unwind(&mut self, record: u32, at: u32, target: u32, value: u32) -> Reply {
        let list = self.cpu.now.regs[FS] + EXCEPTIONS;
        let handler = self.cpu.memory.u32(list);
        if handler == target || !self.is_handler(handler) {
            return Reply::Value(value)
        }
        let function = self.cpu.memory.u32(handler + 4);
        Reply::Call(
            function,
            vec![record, handler, at, at - 8],
            Box::new(move |pc, _| {
                let next = pc.cpu.memory.u32(handler);
                pc.cpu.memory.set(list, next);
                pc.unwind(record, at, target, value)
            }),
        )
    }

    fn describe_exception(&self, record: u32) -> String {
        let field = |n: u32| self.cpu.memory.u32(record + n);
        let (code, address) = (field(0), field(12));
        let what = match code {
            ACCESS_VIOLATION => format!("used the bad address {:x}", field(24)),
            0xc000_0094 | 0xc000_0095 => "divided by zero".into(),
            0xc000_001d => "came to an instruction that isn't known".into(),
            0x8000_0003 => "stopped itself for a debugger".into(),
            CPP_EXCEPTION => "threw a C++ exception that it didn't catch".into(),
            _ => format!("raised exception {:x}", code),
        };
        let _ = self.cpu.memory.take_fault();
        format!("the program {} (at {:x})", what, address)
    }
}

functions! { FUNCTIONS, stdcall, pc:
    RaiseException(code, flags, count, information) {
        let information: Vec<u32> = (0..count.min(15)).map(|n| pc.cpu.memory.u32(information + 4 * n)).collect();
        let record = (pc.cpu.now.regs[ESP] & !15) - RECORD;
        let address = pc.cpu.now.eip;
        pc.new_record(record, code, flags & NOT_CONTINUABLE, address, &information);
        Reply::Raise(record)
    }
    RtlUnwind(target, _address, record, value) {
        let esp = pc.cpu.now.regs[ESP];
        let at = (esp & !15) - RECORD - CONTEXT;
        let flags = UNWINDING | if target == 0 { EXIT_UNWIND } else { 0 };
        let record = if record != 0 {
            let before = pc.cpu.memory.u32(record + 4);
            pc.cpu.memory.set(record + 4, before | flags);
            record
        } else {
            let place = (esp & !15) - RECORD;
            pc.new_record(place, UNWIND, flags, pc.cpu.now.eip, &[]);
            place
        };
        let context = pc.cpu.now.clone();
        pc.write_context(at, &context);
        pc.unwind_below(record, at, target, value)
    }
    SetUnhandledExceptionFilter(filter) { std::mem::replace(&mut pc.exception_filter, filter) }
    UnhandledExceptionFilter(pointers) {
        let text = pc.describe_exception(pc.cpu.memory.u32(pointers));
        Reply::End(Event::Stopped(text))
    }
    AddVectoredExceptionHandler(_first, _handler) { 1 }
    RemoveVectoredExceptionHandler(_handler) { 1 }
    DebugBreak() {
        let record = (pc.cpu.now.regs[ESP] & !15) - RECORD;
        let address = pc.cpu.now.eip;
        pc.new_record(record, 0x8000_0003, 0, address, &[0]);
        Reply::Raise(record)
    }
}

impl Pc {
    /// RtlUnwind keeps its record and context on the stack while handlers run, so those have to stay below them. The
    /// call returns to where RtlUnwind was called in the end, for which the return address and the arguments are put
    /// there once more.
    fn unwind_below(&mut self, record: u32, at: u32, target: u32, value: u32) -> Reply {
        let esp = self.cpu.now.regs[ESP];
        let reply = self.unwind(record, at, target, value);
        match reply {
            Reply::Call(function, arguments, then) => {
                let below = at - 32;
                // A call of its own, whose end puts the stack back to where it was
                let end: Then = Box::new(move |pc, result| {
                    let reply = then(pc, result);
                    pc.end_unwind(reply, esp)
                });
                let reply = Reply::Call(function, arguments, end);
                self.answer(reply, below, 0);
                Reply::Resume
            },
            reply => reply,
        }
    }

    fn end_unwind(&mut self, reply: Reply, esp: u32) -> Reply {
        const ARGUMENTS: u8 = 4;
        match reply {
            Reply::Call(function, arguments, then) => {
                let end: Then = Box::new(move |pc, result| {
                    let reply = then(pc, result);
                    pc.end_unwind(reply, esp)
                });
                Reply::Call(function, arguments, end)
            },
            reply => {
                self.answer(reply, esp, ARGUMENTS);
                Reply::Resume
            },
        }
    }
}
