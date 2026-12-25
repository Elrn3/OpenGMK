//! The parts of Windows that GameMaker's runtime uses.
//!
//! When the program calls a Windows function, it jumps to an address in `OUTSIDE`, where the processor stops. `Pc` then
//! does what the function would do and lets the program go on after the call. Nothing in here calls anything of the
//! real system for the program, except for the files in the folders that it was given (see files.rs).
//!
//! The PC has a clock of its own, which goes on by what the threads do (see threads.rs). With the same answers from the
//! `Host`, everything happens the same way again at the same times.

pub mod case_table;
mod com;
mod crt;
mod d3d9;
mod d3dx;
mod dsound;
mod exceptions;
mod files;
mod heap;
pub mod host;
mod kernel;
mod network;
mod shaders;
mod shell;
mod text;
mod threads;
mod user;
mod winmm;

use crate::{
    cpu::{Cpu, Fault, Stop, EAX, EBP, EBX, EDI, EDX, ESI, ESP, OUTSIDE},
    memory::Memory,
    pe::{self, Module, Name},
};
use heap::Heap;
use host::Host;
use std::{collections::HashMap, fmt::Write as _, path::PathBuf};
use threads::Wait;

pub use files::Folder;

/// A function of Windows, or a method of one of its objects
#[derive(Clone, Copy)]
struct Function {
    name: &'static str,
    /// How many arguments it takes off the stack itself. That's all of them, except in the C library.
    arguments: u8,
    /// Gets the address of its first argument
    run: fn(&mut Pc, u32) -> Reply,
}

/// What a Windows function does in the end
enum Reply {
    /// It returns this
    Value(u32),
    /// It returns 64 bits
    Long(u64),
    /// It returns a floating point number
    Number(f64),
    /// It calls a function of the program with these arguments, and then goes on with what that returned
    Call(u32, Vec<u32>, Then),
    /// The thread waits for something
    Wait(Wait),
    /// Another function, at this address, takes over the call
    Jump(u32),
    /// The registers have been set, and the thread goes on with them
    Resume,
    /// There was an exception, whose record is at this address
    Raise(u32),
    /// The program is over
    End(Event),
}

type Then = Box<dyn FnOnce(&mut Pc, u32) -> Reply>;

impl From<u32> for Reply {
    fn from(value: u32) -> Self {
        Self::Value(value)
    }
}

impl From<i32> for Reply {
    fn from(value: i32) -> Self {
        Self::Value(value as u32)
    }
}

impl From<bool> for Reply {
    fn from(value: bool) -> Self {
        Self::Value(value.into())
    }
}

impl From<()> for Reply {
    fn from((): ()) -> Self {
        Self::Value(0)
    }
}

const fn count(names: &[&str]) -> u8 {
    names.len() as u8
}

/// Makes a list of functions. Each one has its arguments by name and a body that gives a `Reply`, or something that can
/// be one. `stdcall` functions take their arguments off the stack. `cdecl` ones don't, and can get the address of more
/// arguments after a semicolon.
macro_rules! functions {
    (@popped stdcall $($argument:ident)*) => { crate::windows::count(&[$(stringify!($argument)),*]) };
    (@popped cdecl $($argument:ident)*) => { 0 };
    ($list:ident, $kind:ident, $pc:ident: $($name:ident($($argument:ident),* $(; $rest:ident)?) $body:block)*) => {
        pub(super) const $list: &[crate::windows::Function] = &[$(crate::windows::Function {
            name: stringify!($name),
            arguments: functions!(@popped $kind $($argument)*),
            run: |$pc, at| {
                let _ = &$pc;
                let mut _at = at;
                $(
                    let $argument = $pc.cpu.memory.u32(_at);
                    _at = _at.wrapping_add(4);
                )*
                $(let $rest = _at;)?
                crate::windows::Reply::from($body)
            },
        }),*];
    };
}
use functions;

/// What `Pc::run` stopped for
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The program showed a new picture
    Frame,
    /// The program ended with this code
    Ended(u32),
    /// The program can't go on
    Stopped(String),
}

/// A call to the program that a Windows function waits for
struct Frame {
    /// Where the function's return address is on the stack
    esp: u32,
    arguments: u8,
    /// The registers that the caller of the function expects to keep: ebx, ebp, esi and edi
    kept: [u32; 4],
    then: Then,
}

/// Where calls to the program return to
const RETURN: u32 = OUTSIDE.start;
/// Where threads return to at their end
const THREAD_END: u32 = OUTSIDE.start + 4;

/// Errors of Windows functions
mod error {
    pub const FILE_NOT_FOUND: u32 = 2;
    pub const PATH_NOT_FOUND: u32 = 3;
    pub const ACCESS_DENIED: u32 = 5;
    pub const INVALID_HANDLE: u32 = 6;
    pub const NO_MORE_FILES: u32 = 18;
    pub const SHARING_VIOLATION: u32 = 32;
    pub const FILE_EXISTS: u32 = 80;
    pub const INVALID_PARAMETER: u32 = 87;
    pub const DISK_FULL: u32 = 112;
    pub const INSUFFICIENT_BUFFER: u32 = 122;
    pub const INVALID_NAME: u32 = 123;
    pub const MOD_NOT_FOUND: u32 = 126;
    pub const PROC_NOT_FOUND: u32 = 127;
    pub const NEGATIVE_SEEK: u32 = 131;
    pub const DIR_NOT_EMPTY: u32 = 145;
    pub const ALREADY_EXISTS: u32 = 183;
    pub const ENVVAR_NOT_FOUND: u32 = 203;
    pub const DIRECTORY: u32 = 267;
    pub const INVALID_WINDOW_HANDLE: u32 = 1400;
    pub const CANNOT_FIND_WND_CLASS: u32 = 1407;
    pub const RESOURCE_NAME_NOT_FOUND: u32 = 1814;
}

/// A small PC with one program on it
pub struct Pc {
    pub cpu: Cpu,
    pub host: Box<dyn Host>,
    /// Prints every call of a Windows function
    pub trace: bool,
    /// Prints other things that may be of interest
    pub verbose: bool,
    /// Gives the program a console, and prints what it writes to it. Programs with windows normally have none, and
    /// what they do isn't quite the same with one.
    pub console: bool,
    /// The functions by their place in `OUTSIDE`
    functions: Vec<Function>,
    /// The addresses of functions by the DLL that they're in and their name, both in lower case for DLLs
    addresses: HashMap<&'static str, HashMap<&'static str, u32>>,
    /// How often each function was called
    calls: Vec<u64>,
    /// The program itself, then its DLLs
    modules: Vec<Module>,
    heap: Heap,
    threads: threads::Threads,
    kernel: kernel::Kernel,
    files: files::Files,
    user: user::User,
    objects: com::Objects,
    video: d3d9::Video,
    shaders: shaders::Shaders,
    sound: dsound::Sound,
    /// The program's own function for exceptions that nothing else handles
    exception_filter: u32,
    in_filter: bool,
    /// What `run` returns next
    event: Option<Event>,
    /// Pictures shown so far
    pub frames: u64,
}

impl Pc {
    /// Puts the program in a file on a new PC. `folders` are the ones it can use, and the first one is where it is.
    pub fn new(name: &str, file: &[u8], folders: Vec<Folder>, mut host: Box<dyn Host>) -> Result<Self, String> {
        let mut memory = Memory::new();
        let (base, size) = pe::place(file)?;
        if base < OUTSIDE.end || !memory.has(base, size as usize) {
            return Err(format!("the program can't be put at {:x}", base))
        }
        let module = pe::load(&mut memory, file, name, base)?;
        let start = host.start();
        let heap = Heap::new((base + size + 0xffff) & !0xffff);
        let mut pc = Self {
            cpu: Cpu::new(memory),
            host,
            trace: false,
            verbose: false,
            console: false,
            functions: Vec::new(),
            addresses: HashMap::new(),
            calls: Vec::new(),
            modules: vec![module],
            heap,
            threads: Default::default(),
            kernel: kernel::Kernel::new(start),
            files: files::Files::new(folders),
            user: Default::default(),
            objects: Default::default(),
            video: Default::default(),
            shaders: Default::default(),
            sound: Default::default(),
            exception_filter: 0,
            in_filter: false,
            event: None,
            frames: 0,
        };
        pc.add_functions();
        pc.link(0);
        pc.start_main_thread();
        Ok(pc)
    }

    fn add_functions(&mut self) {
        const OWN: &[Function] = &[
            Function { name: "(return)", arguments: 0, run: |pc, _| pc.returned() },
            Function { name: "(end of thread)", arguments: 0, run: |pc, _| pc.end_thread(pc.cpu.now.regs[EAX]) },
        ];
        self.functions.extend_from_slice(OWN);
        let lists: &[(&str, &[Function])] = &[
            ("kernel32.dll", kernel::FUNCTIONS),
            ("kernel32.dll", heap::FUNCTIONS),
            ("kernel32.dll", threads::FUNCTIONS),
            ("kernel32.dll", files::FUNCTIONS),
            ("kernel32.dll", text::FUNCTIONS),
            ("kernel32.dll", exceptions::FUNCTIONS),
            ("user32.dll", user::FUNCTIONS),
            ("user32.dll", text::USER_FUNCTIONS),
            ("user32.dll", text::PRINT_FUNCTIONS),
            ("gdi32.dll", shell::GDI_FUNCTIONS),
            ("gdiplus.dll", shell::GDIPLUS_FUNCTIONS),
            ("advapi32.dll", shell::REGISTRY_FUNCTIONS),
            ("shell32.dll", shell::SHELL_FUNCTIONS),
            ("ole32.dll", shell::OLE_FUNCTIONS),
            ("oleaut32.dll", shell::OLEAUT_FUNCTIONS),
            ("comctl32.dll", shell::COMCTL_FUNCTIONS),
            ("comdlg32.dll", shell::COMDLG_FUNCTIONS),
            ("version.dll", shell::VERSION_FUNCTIONS),
            ("dbghelp.dll", shell::DEBUG_FUNCTIONS),
            ("winmm.dll", winmm::FUNCTIONS),
            ("wininet.dll", network::INTERNET_FUNCTIONS),
            ("ws2_32.dll", network::SOCKET_FUNCTIONS),
            ("d3d9.dll", d3d9::FUNCTIONS),
            ("d3dx9_43.dll", d3dx::FUNCTIONS),
            ("dsound.dll", dsound::FUNCTIONS),
            ("msvcrt.dll", crt::FUNCTIONS),
        ];
        for (dll, list) in lists {
            for function in *list {
                let address = OUTSIDE.start + 4 * self.functions.len() as u32;
                self.functions.push(*function);
                self.addresses.entry(dll).or_default().insert(function.name, address);
            }
        }
        self.add_methods();
        self.calls = vec![0; self.functions.len()];
    }

    /// Adds one more function while the program runs, and gives its address
    fn add_function(&mut self, function: Function) -> u32 {
        self.functions.push(function);
        self.calls.push(0);
        OUTSIDE.start + 4 * (self.functions.len() as u32 - 1)
    }

    /// The address of a function that's done in here
    fn own_function(&self, dll: &str, name: &Name) -> Option<u32> {
        let list = self.addresses.get(dll)?;
        match name {
            Name::Text(name) => {
                let other = crt::OTHER_NAMES.iter().find(|other| other.0 == name).map(|other| other.1);
                list.get(other.unwrap_or(name)).copied()
            },
            Name::Ordinal(number) => {
                let place = ORDINALS.iter().find(|(of, n, _)| *of == dll && n == number)?;
                list.get(place.2).copied()
            },
        }
    }

    /// Writes the addresses of the functions that a module uses where it wants them. It only finds out that there's no
    /// such function when it calls it.
    fn link(&mut self, module: usize) {
        for import in std::mem::take(&mut self.modules[module].imports) {
            let data = match &import.name {
                Name::Text(name) if import.dll == "msvcrt.dll" => crt::DATA.iter().find(|data| data.0 == name),
                _ => None,
            };
            let address = match (self.own_function(&import.dll, &import.name), data) {
                (Some(address), _) => address,
                (None, Some(&(_, size))) => self.allocate_zeroed(size),
                (None, None) => self.missing_function(&import.dll, &import.name),
            };
            self.cpu.memory.set(import.slot, address);
        }
    }

    fn missing_function(&mut self, dll: &str, name: &Name) -> u32 {
        let name = match name {
            Name::Text(name) => format!("{} of {}", name, dll),
            Name::Ordinal(number) => format!("function {} of {}", number, dll),
        };
        self.note(format_args!("there's no {}", name));
        // (There are only as many of these as names in the program's files)
        let name: &'static str = Box::leak(name.into_boxed_str());
        self.add_function(Function {
            name,
            arguments: 0,
            run: |pc, at| {
                let place = (pc.cpu.now.eip - OUTSIDE.start) / 4;
                let from = pc.cpu.memory.u32(at.wrapping_sub(4));
                let name = pc.functions[place as usize].name;
                Reply::End(Event::Stopped(format!("the program needs {} (at {:x})", name, from)))
            },
        })
    }

    /// Runs the program until something happens that the front end has to know about
    pub fn run(&mut self) -> Event {
        loop {
            if let Some(event) = self.event.take() {
                if event != Event::Frame {
                    // It stays over
                    self.event = Some(event.clone());
                }
                return event
            }
            if self.threads.switch {
                self.schedule();
                continue
            }
            match self.cpu.run() {
                Stop::Outside(address) => self.call_function(address),
                Stop::Limit => self.threads.switch = true,
                Stop::Fault(fault) => self.fault(fault),
            }
        }
    }

    /// The program jumped to an address in `OUTSIDE`
    fn call_function(&mut self, address: u32) {
        let place = ((address - OUTSIDE.start) / 4) as usize;
        let esp = self.cpu.now.regs[ESP];
        let Some(&function) = self.functions.get(place).filter(|_| address % 4 == 0) else {
            return self.fault(Fault::Memory(address))
        };
        self.calls[place] += 1;
        if self.trace {
            self.trace_call(&function, esp);
        }
        let reply = (function.run)(self, esp.wrapping_add(4));
        // Windows functions crash with bad addresses as well
        let reply = match self.cpu.memory.take_fault() {
            Some(bad) if !matches!(reply, Reply::End(_)) => self.bad_address(bad, esp),
            _ => reply,
        };
        self.answer(reply, esp, function.arguments);
    }

    /// Does what a Windows function decided on. `esp` is where its return address is.
    fn answer(&mut self, reply: Reply, esp: u32, arguments: u8) {
        let regs = &mut self.cpu.now.regs;
        match reply {
            Reply::Value(value) => {
                regs[EAX] = value;
                self.go_back(esp, arguments);
            },
            Reply::Long(value) => {
                regs[EAX] = value as u32;
                regs[EDX] = (value >> 32) as u32;
                self.go_back(esp, arguments);
            },
            Reply::Number(value) => {
                self.cpu.now.fpu.push_f64(value);
                self.go_back(esp, arguments);
            },
            Reply::Call(function, values, then) => {
                let kept = [regs[EBX], regs[EBP], regs[ESI], regs[EDI]];
                regs[ESP] = esp;
                let frames = self.threads.frames();
                // What was further down the stack isn't there any more (see `returned`)
                while frames.last().map_or(false, |frame| frame.esp <= esp) {
                    frames.pop();
                }
                frames.push(Frame { esp, arguments, kept, then });
                for &value in values.iter().rev() {
                    self.cpu.push(value);
                }
                self.cpu.push(RETURN);
                self.cpu.now.eip = function;
            },
            Reply::Wait(wait) => self.wait(wait, esp, arguments),
            Reply::Jump(function) => self.cpu.now.eip = function,
            Reply::Resume => (),
            Reply::Raise(record) => self.raise(record, esp, arguments),
            Reply::End(event) => self.event = Some(event),
        }
    }

    /// Returns from a Windows function
    fn go_back(&mut self, esp: u32, arguments: u8) {
        self.cpu.now.eip = self.cpu.memory.u32(esp);
        self.cpu.now.regs[ESP] = esp.wrapping_add(4 + 4 * u32::from(arguments));
    }

    /// A function of the program that a Windows function called has returned
    fn returned(&mut self) -> Reply {
        let regs = &self.cpu.now.regs;
        let (esp, value) = (regs[ESP], regs[EAX]);
        let frames = self.threads.frames();
        // Calls that never returned, because an exception or longjmp went past them
        while frames.last().map_or(false, |frame| frame.esp < esp) {
            frames.pop();
        }
        let Some(frame) = frames.pop() else {
            return Reply::End(Event::Stopped("a function returned that wasn't called".into()))
        };
        let regs = &mut self.cpu.now.regs;
        [regs[EBX], regs[EBP], regs[ESI], regs[EDI]] = frame.kept;
        let reply = (frame.then)(self, value);
        self.answer(reply, frame.esp, frame.arguments);
        Reply::Resume
    }

    /// Calls functions of the program one after the other, and returns `value` in the end
    fn call_all(&mut self, mut calls: std::vec::IntoIter<(u32, Vec<u32>)>, value: u32) -> Reply {
        match calls.next() {
            Some((function, arguments)) => {
                Reply::Call(function, arguments, Box::new(move |pc, _| pc.call_all(calls, value)))
            },
            None => Reply::Value(value),
        }
    }

    fn log(&mut self, line: std::fmt::Arguments) {
        self.host.log(&line.to_string());
    }

    /// Something the program itself wrote. It's marked as that, as it belongs to whoever made the program: bug reports
    /// for everyone to see leave it out (see PublicReport.java).
    fn log_text(&mut self, text: &str) {
        for line in text.lines() {
            self.log(format_args!("[game] {}", line));
        }
    }

    /// Something that's only of interest when looking for a mistake
    fn note(&mut self, line: std::fmt::Arguments) {
        if self.verbose || self.trace {
            self.log(line);
        }
    }

    fn trace_call(&mut self, function: &Function, esp: u32) {
        let memory = &self.cpu.memory;
        let (count, thread) = (self.cpu.count, self.threads.current_id());
        let mut line = format!("{} [{}] {:08x} {}(", count, thread, memory.u32(esp), function.name);
        for n in 0..u32::from(function.arguments.max(if function.name.starts_with('(') { 0 } else { 1 })) {
            let _ = write!(line, "{}{:x}", if n > 0 { ", " } else { "" }, memory.u32(esp + 4 + 4 * n));
        }
        line.push(')');
        let _ = self.cpu.memory.take_fault();
        self.host.log(&line);
    }

    /// How often each function was called that was called at all
    pub fn calls(&self) -> Vec<(String, u64)> {
        let mut calls: Vec<_> = self.functions.iter().zip(&self.calls).filter(|(_, &n)| n > 0).collect();
        calls.sort_by_key(|(function, _)| function.name);
        calls.into_iter().map(|(function, &n)| (function.name.to_string(), n)).collect()
    }

    /// Where the program is, for people who look for a mistake: every thread with its registers and what may be return
    /// addresses on its stack
    pub fn describe(&self) -> String {
        let mut text = String::new();
        for (id, state, context) in self.threads.describe(&self.cpu.now) {
            let (address, registers) = (context.eip, &context.regs[..8]);
            let _ = writeln!(text, "thread {} ({}) at {:08x}, registers {:08x?}", id, state, address, registers);
            let _ = write!(text, "  called from");
            let program = &self.modules[0];
            let esp = context.regs[ESP];
            let calls = (0..2000).map(|n| self.cpu.memory.u32(esp.wrapping_add(4 * n)));
            for address in calls.filter(|&a| program.contains(a) && self.follows_a_call(a)).take(24) {
                let _ = write!(text, " {:x}", address);
            }
            let _ = writeln!(text);
        }
        let _ = self.cpu.memory.take_fault();
        text
    }

    /// Whether the instruction before an address could be a call
    fn follows_a_call(&self, address: u32) -> bool {
        let before = |n: u32| self.cpu.memory.u8(address.wrapping_sub(n));
        let indirect = |n: u32| before(n) == 0xff && before(n - 1) >> 3 & 7 == 2;
        before(5) == 0xe8 || indirect(2) || indirect(3) || indirect(6)
    }
}

/// The names of functions that programs ask for by number
const ORDINALS: &[(&str, u16, &str)] = &[
    ("comctl32.dll", 17, "InitCommonControls"),
    ("oleaut32.dll", 2, "SysAllocString"),
    ("oleaut32.dll", 6, "SysFreeString"),
    ("oleaut32.dll", 7, "SysStringLen"),
    ("oleaut32.dll", 8, "VariantInit"),
    ("oleaut32.dll", 9, "VariantClear"),
    ("ws2_32.dll", 1, "accept"),
    ("ws2_32.dll", 2, "bind"),
    ("ws2_32.dll", 3, "closesocket"),
    ("ws2_32.dll", 4, "connect"),
    ("ws2_32.dll", 5, "getpeername"),
    ("ws2_32.dll", 6, "getsockname"),
    ("ws2_32.dll", 7, "getsockopt"),
    ("ws2_32.dll", 8, "htonl"),
    ("ws2_32.dll", 9, "htons"),
    ("ws2_32.dll", 10, "ioctlsocket"),
    ("ws2_32.dll", 11, "inet_addr"),
    ("ws2_32.dll", 12, "inet_ntoa"),
    ("ws2_32.dll", 13, "listen"),
    ("ws2_32.dll", 14, "ntohl"),
    ("ws2_32.dll", 15, "ntohs"),
    ("ws2_32.dll", 16, "recv"),
    ("ws2_32.dll", 17, "recvfrom"),
    ("ws2_32.dll", 18, "select"),
    ("ws2_32.dll", 19, "send"),
    ("ws2_32.dll", 20, "sendto"),
    ("ws2_32.dll", 21, "setsockopt"),
    ("ws2_32.dll", 22, "shutdown"),
    ("ws2_32.dll", 23, "socket"),
    ("ws2_32.dll", 51, "gethostbyaddr"),
    ("ws2_32.dll", 52, "gethostbyname"),
    ("ws2_32.dll", 57, "gethostname"),
    ("ws2_32.dll", 111, "WSAGetLastError"),
    ("ws2_32.dll", 112, "WSASetLastError"),
    ("ws2_32.dll", 115, "WSAStartup"),
    ("ws2_32.dll", 116, "WSACleanup"),
    ("ws2_32.dll", 151, "__WSAFDIsSet"),
];

/// The folder that a program's saves go in by default, seen from the program
pub const LOCAL_FOLDER: &str = r"C:\Users\Player\AppData\Local";
pub const ROAMING_FOLDER: &str = r"C:\Users\Player\AppData\Roaming";
pub const TEMP_FOLDER: &str = r"C:\Users\Player\AppData\Local\Temp";
/// Where the program itself is
pub const GAME_FOLDER: &str = r"C:\game";

/// The folders for a game in `folder`: its own one, and those for saves, which are in there as well. `temporary` is
/// where files go that are only needed while it runs. It doesn't have to exist, and should be empty: what's left from
/// another time would change what the game does.
pub fn game_folders(folder: PathBuf, temporary: PathBuf) -> Vec<Folder> {
    let user = folder.join("AppData");
    vec![
        Folder { name: GAME_FOLDER.into(), real: folder },
        Folder { name: TEMP_FOLDER.into(), real: temporary },
        Folder { name: LOCAL_FOLDER.into(), real: user.join("Local") },
        Folder { name: ROAMING_FOLDER.into(), real: user.join("Roaming") },
    ]
}
