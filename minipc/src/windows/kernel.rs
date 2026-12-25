//! The program itself and its DLLs, the environment, and dates.

use super::{
    error, files::SYSTEM_FOLDER, functions, host::Start, Event, Function, Name, Pc, Reply, GAME_FOLDER, LOCAL_FOLDER,
    ROAMING_FOLDER, TEMP_FOLDER,
};
use crate::pe;
use std::collections::{BTreeMap, HashMap};

pub(super) const PROCESS_ID: u32 = 0x4d4;
const PROCESS: u32 = u32::MAX;

/// Handles for the DLLs that are done in here
const FIRST_LIBRARY: u32 = 0x2f_1000;
const FIRST_OTHER_LIBRARY: u32 = 0x2f_8000;

pub(super) struct Kernel {
    start: Start,
    /// The DLLs that were asked for by name, by their handles
    libraries: Vec<String>,
    /// The game's DLLs that can't be run, because they're for .NET
    other_libraries: Vec<String>,
    environment: BTreeMap<String, (String, String)>,
    command_line: [u32; 2],
    /// Texts that always stay in the same place
    pub names: HashMap<&'static str, u32>,
    /// The C library's last random number, and where its errors are
    pub random: u32,
    pub errno: u32,
}

impl Kernel {
    pub fn new(start: Start) -> Self {
        let mut environment = BTreeMap::new();
        for (name, value) in [
            ("ALLUSERSPROFILE", r"C:\ProgramData"),
            ("APPDATA", ROAMING_FOLDER),
            ("COMPUTERNAME", "PC"),
            ("ComSpec", r"C:\Windows\system32\cmd.exe"),
            ("HOMEDRIVE", "C:"),
            ("HOMEPATH", r"\Users\Player"),
            ("LOCALAPPDATA", LOCAL_FOLDER),
            ("NUMBER_OF_PROCESSORS", "1"),
            ("OS", "Windows_NT"),
            ("Path", r"C:\Windows\system32;C:\Windows"),
            ("PROCESSOR_ARCHITECTURE", "x86"),
            ("ProgramFiles", r"C:\Program Files"),
            ("SystemDrive", "C:"),
            ("SystemRoot", r"C:\Windows"),
            ("TEMP", TEMP_FOLDER),
            ("TMP", TEMP_FOLDER),
            ("USERNAME", "Player"),
            ("USERPROFILE", r"C:\Users\Player"),
            ("windir", r"C:\Windows"),
        ] {
            environment.insert(name.to_uppercase(), (name.into(), value.into()));
        }
        Self {
            start,
            libraries: Vec::new(),
            other_libraries: Vec::new(),
            environment,
            command_line: [0; 2],
            names: HashMap::new(),
            random: 1,
            errno: 0,
        }
    }
}

/// The days from 1970 to a date
fn days_to(year: i64, month: i64, day: i64) -> i64 {
    // Years that start in March have their leap day at the end
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    era * 146_097 + year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year - 719_468
}

/// The year, month and day so many days after the start of 1970
fn date_of(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day = days.rem_euclid(146_097);
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let day_of_year = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month + 2) / 5 + 1;
    let month = if month < 10 { month + 3 } else { month - 9 };
    (year + era * 400 + i64::from(month <= 2), month, day)
}

/// From the start of 1601, where Windows starts to count, to 1970, in steps of 100 ns
const SINCE_1601: u64 = 116_444_736_000_000_000;
const SECOND: u64 = 10_000_000;
const DAY: u64 = 86_400 * SECOND;

/// The fields of a SYSTEMTIME for a time in steps of 100 ns since 1601
pub(super) fn fields_of(time: u64) -> [u16; 8] {
    let days = (time / DAY) as i64;
    let (year, month, day) = date_of(days - (SINCE_1601 / DAY) as i64);
    let rest = time % DAY / (SECOND / 1000);
    // (1601 began with a Monday)
    let weekday = (days + 1) % 7;
    let time = [rest / 3_600_000, rest / 60_000 % 60, rest / 1000 % 60, rest % 1000].map(|n| n as u16);
    let [hour, minute, second, millisecond] = time;
    [year as u16, month as u16, weekday as u16, day as u16, hour, minute, second, millisecond]
}

fn time_of(fields: [u16; 8]) -> u64 {
    let [year, month, _, day, hour, minute, second, millisecond] = fields.map(i64::from);
    let days = days_to(year, month, day) + (SINCE_1601 / DAY) as i64;
    let milliseconds = ((days * 24 + hour) * 60 + minute) * 60_000 + second * 1000 + millisecond;
    milliseconds.max(0) as u64 * (SECOND / 1000)
}

impl Pc {
    /// The date and time in steps of 100 ns since 1601. Windows only changes it once a millisecond, at best.
    pub(super) fn file_time(&self) -> u64 {
        const STEP: u64 = SECOND / 1000;
        (SINCE_1601 + (self.kernel.start.time + self.now()) / 100) / STEP * STEP
    }

    pub(super) fn to_local_time(&self, time: u64) -> u64 {
        time.saturating_add_signed(i64::from(self.kernel.start.zone) * 60 * SECOND as i64)
    }

    pub(super) fn read_fields(&self, at: u32) -> [u16; 8] {
        std::array::from_fn(|n| self.cpu.memory.u16(at + 2 * n as u32))
    }

    fn write_fields(&mut self, at: u32, fields: [u16; 8]) {
        for (n, field) in (0..).zip(fields) {
            self.cpu.memory.set(at + 2 * n, field);
        }
    }

    pub(super) fn variable(&self, name: &str) -> Option<&str> {
        self.kernel.environment.get(&name.to_uppercase()).map(|(_, value)| value.as_str())
    }

    /// Puts the values of variables where a text has their names, as in %TEMP%
    fn expand(&self, text: &str) -> String {
        let mut parts = text.split('%');
        let mut result = parts.next().unwrap_or_default().to_string();
        let mut parts = parts.peekable();
        while let Some(part) = parts.next() {
            match self.variable(part) {
                Some(value) if parts.peek().is_some() => {
                    result.push_str(value);
                    result.push_str(parts.next().unwrap_or_default());
                },
                _ => {
                    result.push('%');
                    result.push_str(part);
                },
            }
        }
        result
    }

    fn set_variable(&mut self, name: String, value: Option<String>) {
        match value {
            Some(value) => drop(self.kernel.environment.insert(name.to_uppercase(), (name, value))),
            None => drop(self.kernel.environment.remove(&name.to_uppercase())),
        }
    }

    /// All variables, each with a zero after it, and one more in the end
    fn environment_text(&self) -> String {
        let mut text: String =
            self.kernel.environment.values().map(|(name, value)| format!("{}={}\0", name, value)).collect();
        text.push('\0');
        text
    }

    fn command_line(&mut self, wide: bool) -> u32 {
        let known = self.kernel.command_line[usize::from(wide)];
        if known != 0 {
            return known
        }
        let text = format!("\"{}\"", self.module_path(0));
        let address = if wide { self.new_wide_text(&text) } else { self.new_ansi_text(&text) };
        self.kernel.command_line[usize::from(wide)] = address;
        address
    }

    /// The handle of a DLL that's done in here
    fn library(&mut self, name: &str) -> Option<u32> {
        if !self.addresses.contains_key(name) {
            return None
        }
        let libraries = &mut self.kernel.libraries;
        let place = libraries.iter().position(|known| known == name).unwrap_or_else(|| {
            libraries.push(name.into());
            libraries.len() - 1
        });
        Some(FIRST_LIBRARY + 16 * place as u32)
    }

    /// The name that a DLL or program is known by: without a folder, in lower case, and with an ending
    fn module_name(path: &str) -> String {
        let name = path.rsplit(['\\', '/']).next().unwrap_or(path).to_lowercase();
        if name.contains('.') { name } else { name + ".dll" }
    }

    fn module_handle(&mut self, path: &str) -> u32 {
        let name = Self::module_name(path);
        let loaded = self.modules.iter().find(|module| module.name == name).map(|module| module.base);
        // (Windows only knows the ones that are loaded, but there's no way to tell that they aren't)
        let handle = loaded.or_else(|| self.library(&name));
        handle.unwrap_or_else(|| self.fail(error::MOD_NOT_FOUND, 0))
    }

    /// Loads a DLL, either one that's done in here or a file in the game's folder
    fn load_library(&mut self, path: &str) -> Reply {
        let name = Self::module_name(path);
        if let Some(handle) = self.library(&name) {
            return handle.into()
        }
        if let Some(module) = self.modules.iter().find(|module| module.name == name) {
            return module.base.into()
        }
        let path = if name.ends_with(".dll") && !path.contains('.') { format!("{}.dll", path) } else { path.into() };
        let start = self.start_file(&path);
        if let Some(n) = self.kernel.other_libraries.iter().position(|library| *library == name) {
            return (FIRST_OTHER_LIBRARY + 16 * n as u32).into()
        }
        start.unwrap_or_else(|| {
            self.note(format_args!("there's no {}", path));
            self.fail(error::MOD_NOT_FOUND, 0).into()
        })
    }

    /// Loads a DLL and lets it start. In the end, that gives its address.
    pub(super) fn start_file(&mut self, path: &str) -> Option<Reply> {
        let place = self.load_file(path)?;
        let (base, entry) = (self.modules[place].base, self.modules[place].entry);
        let mut calls = self.start_calls(place, 1);
        if entry != 0 {
            calls.push((entry, vec![base, 1, 0]));
        }
        Some(self.call_all(calls.into_iter(), base))
    }

    /// Puts a DLL into memory and gives its place in `modules`
    fn load_file(&mut self, path: &str) -> Option<usize> {
        let file = self.read_file(path)?;
        let name = Self::module_name(path);
        if pe::is_dotnet(&file) {
            if !self.kernel.other_libraries.contains(&name) {
                self.log(format_args!("{} is for .NET, so it can't be run", name));
                self.kernel.other_libraries.push(name);
            }
            return None
        }
        let (_, size) = pe::place(&file).ok()?;
        let base = self.pages(size);
        if base == 0 {
            return None
        }
        match pe::load(&mut self.cpu.memory, &file, &name, base) {
            Ok(module) => {
                self.note(format_args!("loaded {} to {:x}", name, base));
                self.modules.push(module);
                let place = self.modules.len() - 1;
                self.link(place);
                Some(place)
            },
            Err(problem) => {
                self.log(format_args!("can't load {}: {}", name, problem));
                self.free_pages(base);
                None
            },
        }
    }

    fn function_address(&mut self, module: u32, name: Name) -> u32 {
        let others = FIRST_OTHER_LIBRARY..FIRST_OTHER_LIBRARY + 16 * self.kernel.other_libraries.len() as u32;
        let found = if module == 0 {
            None
        } else if let Some(module) = self.modules.iter().find(|loaded| loaded.base == module) {
            module.export(&name)
        } else if others.contains(&module) {
            // GameMaker expects a number or a text from it, so this returns zero in both ways
            let name: &'static str = Box::leak(format!("{:?} of a .NET DLL", name).into_boxed_str());
            let nothing = |pc: &mut Pc, _| {
                pc.cpu.now.fpu.push_f64(0.0);
                Reply::Value(0)
            };
            Some(self.add_function(Function { name, arguments: 0, run: nothing }))
        } else {
            let place = (module.wrapping_sub(FIRST_LIBRARY) / 16) as usize;
            let library = self.kernel.libraries.get(place).cloned();
            library.and_then(|library| self.own_function(&library, &name))
        };
        if found.is_none() {
            self.note(format_args!("there's no function {:?} in {:x}", name, module));
        }
        found.unwrap_or_else(|| self.fail(error::PROC_NOT_FOUND, 0))
    }


    fn module_path(&self, module: u32) -> String {
        match self.modules.iter().find(|loaded| loaded.base == module || module == 0) {
            Some(module) => format!("{}\\{}", GAME_FOLDER, module.file),
            None => {
                let library = self.kernel.libraries.get((module.wrapping_sub(FIRST_LIBRARY) / 16) as usize);
                library.map_or(String::new(), |name| format!("{}\\{}", SYSTEM_FOLDER, name))
            },
        }
    }

    /// Where the module is that a function gets a handle or an address of. Zero is the program.
    pub(super) fn module_at(&self, handle: u32) -> Option<&pe::Module> {
        if handle == 0 { self.modules.first() } else { self.modules.iter().find(|module| module.contains(handle)) }
    }

    fn find_resource(&mut self, module: u32, name: u32, kind: u32, wide: bool) -> u32 {
        let name_text = |pc: &Self| {
            let text = if wide { pc.wide_text(name) } else { pc.ansi_text(name) };
            text.encode_utf16().collect::<Vec<_>>()
        };
        let found = self.module_at(module).and_then(|module| match name {
            0..=0xffff => module.resource(&self.cpu.memory, kind, name),
            _ => module.resource_named(&self.cpu.memory, kind, &name_text(self)),
        });
        let Some((address, length)) = found else { return 0 };
        // What programs get is the entry in the list, but all they do with it is to give it back
        let entry = self.allocate(8);
        self.cpu.memory.set(entry, address);
        self.cpu.memory.set(entry + 4, length);
        entry
    }

    fn write_startup_info(&mut self, at: u32) {
        self.cpu.memory.fill(at, 68, 0);
        self.cpu.memory.set(at, 68u32);
    }

    fn write_system_info(&mut self, at: u32) {
        self.cpu.memory.fill(at, 36, 0);
        let fields = [(4, 0x1000), (8, 0x1_0000), (12, 0x7ffe_ffff), (16, 1), (20, 1), (24, 586), (28, 0x1_0000)];
        for (offset, value) in fields {
            self.cpu.memory.set::<u32>(at + offset, value);
        }
        self.cpu.memory.set(at + 32, 6u16);
        self.cpu.memory.set(at + 34, 0x0f06u16);
    }

    /// What Windows 8 and later tell programs that don't say they know about anything newer
    fn write_version(&mut self, at: u32) {
        for (offset, value) in [(4, 6), (8, 2), (12, 9200), (16, 2)] {
            self.cpu.memory.set::<u32>(at + offset, value);
        }
        self.cpu.memory.set(at + 20, 0u16);
    }

    fn message_text(&mut self, flags: u32, source: u32, code: u32, out: u32, size: u32, wide: bool) -> u32 {
        const ALLOCATE: u32 = 0x100;
        const FROM_STRING: u32 = 0x400;
        let text = if flags & FROM_STRING != 0 {
            if wide { self.wide_text(source) } else { self.ansi_text(source) }
        } else {
            format!("Error {}.\r\n", code)
        };
        if flags & ALLOCATE != 0 {
            let address = if wide { self.new_wide_text(&text) } else { self.new_ansi_text(&text) };
            self.cpu.memory.set(out, address);
            text.encode_utf16().count() as u32
        } else {
            self.put_text(out, size, &text, wide)
        }
    }

    fn interlocked(&mut self, at: u32, change: impl FnOnce(u32) -> u32) -> (u32, u32) {
        let old = self.cpu.memory.u32(at);
        let new = change(old);
        self.cpu.memory.set(at, new);
        (old, new)
    }
}

functions! { FUNCTIONS, stdcall, pc:
    GetLastError() { pc.last_error() }
    SetLastError(error) { pc.set_last_error(error) }
    RestoreLastError(error) { pc.set_last_error(error) }
    SetErrorMode(_mode) { 0 }
    GetErrorMode() { 0 }

    GetCurrentProcess() { PROCESS }
    GetCurrentProcessId() { PROCESS_ID }
    ExitProcess(code) { Reply::End(Event::Ended(code)) }
    TerminateProcess(_process, code) { Reply::End(Event::Ended(code)) }
    GetExitCodeProcess(process, code) {
        pc.cpu.memory.set(code, if process == PROCESS { 259u32 } else { 0 });
        true
    }
    OpenProcess(_access, _inherit, _id) { pc.fail(error::ACCESS_DENIED, 0) }
    CreateProcessA(_name, command, _p, _t, _inherit, _flags, _environment, _folder, _startup, _information) {
        let command = pc.ansi_text(command);
        pc.log(format_args!("the program wanted to start {}", command));
        pc.fail(error::FILE_NOT_FOUND, 0)
    }
    CreateProcessW(_name, command, _p, _t, _inherit, _flags, _environment, _folder, _startup, _information) {
        let command = pc.wide_text(command);
        pc.log(format_args!("the program wanted to start {}", command));
        pc.fail(error::FILE_NOT_FOUND, 0)
    }
    SetPriorityClass(_process, _class) { true }
    GetPriorityClass(_process) { 0x20 }
    GetProcessAffinityMask(_process, process, system) {
        pc.cpu.memory.set(process, 1u32);
        pc.cpu.memory.set(system, 1u32);
        true
    }
    SetProcessAffinityMask(_process, _mask) { true }
    GetProcessTimes(_process, created, ended, kernel, user) {
        let time = pc.now() / 100;
        for (at, value) in [(created, SINCE_1601), (ended, 0), (kernel, 0), (user, time)] {
            pc.cpu.memory.set(at, value);
        }
        true
    }

    GetModuleHandleA(name) {
        let name = if name == 0 { String::new() } else { pc.ansi_text(name) };
        if name.is_empty() { pc.modules[0].base } else { pc.module_handle(&name) }
    }
    GetModuleHandleW(name) {
        let name = if name == 0 { String::new() } else { pc.wide_text(name) };
        if name.is_empty() { pc.modules[0].base } else { pc.module_handle(&name) }
    }
    GetModuleHandleExA(flags, name, out) {
        const FROM_ADDRESS: u32 = 4;
        let handle = if name == 0 {
            pc.modules[0].base
        } else if flags & FROM_ADDRESS != 0 {
            pc.module_at(name).map_or(0, |module| module.base)
        } else {
            let name = pc.ansi_text(name);
            pc.module_handle(&name)
        };
        pc.cpu.memory.set(out, handle);
        handle != 0
    }
    GetModuleHandleExW(flags, name, out) {
        const FROM_ADDRESS: u32 = 4;
        let handle = if name == 0 {
            pc.modules[0].base
        } else if flags & FROM_ADDRESS != 0 {
            pc.module_at(name).map_or(0, |module| module.base)
        } else {
            let name = pc.wide_text(name);
            pc.module_handle(&name)
        };
        pc.cpu.memory.set(out, handle);
        handle != 0
    }
    GetModuleFileNameA(module, out, size) {
        let path = pc.module_path(module);
        pc.put_text(out, size, &path, false)
    }
    GetModuleFileNameW(module, out, size) {
        let path = pc.module_path(module);
        pc.put_text(out, size, &path, true)
    }
    LoadLibraryA(name) {
        let name = pc.ansi_text(name);
        pc.load_library(&name)
    }
    LoadLibraryW(name) {
        let name = pc.wide_text(name);
        pc.load_library(&name)
    }
    LoadLibraryExA(name, _file, _flags) {
        let name = pc.ansi_text(name);
        pc.load_library(&name)
    }
    LoadLibraryExW(name, _file, _flags) {
        let name = pc.wide_text(name);
        pc.load_library(&name)
    }
    FreeLibrary(_module) {
        // They stay, in case they're wanted again
        true
    }
    FreeLibraryAndExitThread(_module, code) { pc.end_thread(code) }
    DisableThreadLibraryCalls(_module) { true }
    GetProcAddress(module, name) {
        let name = match name {
            0..=0xffff => Name::Ordinal(name as u16),
            _ => Name::Text(pc.ansi_text(name)),
        };
        pc.function_address(module, name)
    }
    FindResourceA(module, name, kind) { pc.find_resource(module, name, kind, false) }
    FindResourceW(module, name, kind) { pc.find_resource(module, name, kind, true) }
    LoadResource(_module, resource) { if resource == 0 { 0 } else { pc.cpu.memory.u32(resource) } }
    LockResource(data) { data }
    SizeofResource(_module, resource) { if resource == 0 { 0 } else { pc.cpu.memory.u32(resource + 4) } }
    FreeResource(_data) { false }

    GetCommandLineA() { pc.command_line(false) }
    GetCommandLineW() { pc.command_line(true) }
    GetStartupInfoA(out) { pc.write_startup_info(out) }
    GetStartupInfoW(out) { pc.write_startup_info(out) }
    GetEnvironmentStrings() {
        let text = pc.environment_text();
        pc.new_ansi_text(&text)
    }
    GetEnvironmentStringsA() {
        let text = pc.environment_text();
        pc.new_ansi_text(&text)
    }
    GetEnvironmentStringsW() {
        let text = pc.environment_text();
        pc.new_wide_text(&text)
    }
    FreeEnvironmentStringsA(text) { pc.free(text) }
    FreeEnvironmentStringsW(text) { pc.free(text) }
    GetEnvironmentVariableA(name, out, size) {
        let name = pc.ansi_text(name);
        match pc.variable(&name).map(str::to_string) {
            Some(value) => pc.put_text_or_length(out, size, &value, false),
            None => pc.fail(error::ENVVAR_NOT_FOUND, 0),
        }
    }
    GetEnvironmentVariableW(name, out, size) {
        let name = pc.wide_text(name);
        match pc.variable(&name).map(str::to_string) {
            Some(value) => pc.put_text_or_length(out, size, &value, true),
            None => pc.fail(error::ENVVAR_NOT_FOUND, 0),
        }
    }
    SetEnvironmentVariableA(name, value) {
        let (name, value) = (pc.ansi_text(name), (value != 0).then(|| pc.ansi_text(value)));
        pc.set_variable(name, value);
        true
    }
    SetEnvironmentVariableW(name, value) {
        let (name, value) = (pc.wide_text(name), (value != 0).then(|| pc.wide_text(value)));
        pc.set_variable(name, value);
        true
    }
    ExpandEnvironmentStringsA(text, out, size) {
        let text = pc.ansi_text(text);
        let text = pc.expand(&text);
        pc.put_text(out, size, &text, false);
        pc.to_ansi(&text).len() as u32 + 1
    }
    ExpandEnvironmentStringsW(text, out, size) {
        let text = pc.wide_text(text);
        let text = pc.expand(&text);
        pc.put_text(out, size, &text, true);
        text.encode_utf16().count() as u32 + 1
    }

    GetVersion() { 9200 << 16 | 2 << 8 | 6 }
    GetVersionExA(out) {
        pc.write_version(out);
        true
    }
    GetVersionExW(out) {
        pc.write_version(out);
        true
    }
    VerSetConditionMask(low, high, _kind, _condition) { Reply::Long(u64::from(high) << 32 | u64::from(low)) }
    VerifyVersionInfoW(_information, _kinds, _low, _high) { true }
    GetSystemInfo(out) { pc.write_system_info(out) }
    GetNativeSystemInfo(out) { pc.write_system_info(out) }
    IsWow64Process(_process, out) {
        pc.cpu.memory.set(out, 0u32);
        true
    }
    GetCurrentProcessorNumber() { 0 }
    FlushProcessWriteBuffers() {}
    GetComputerNameA(out, size) {
        let length = pc.put_text(out, 16, "PC", false);
        pc.cpu.memory.set(size, length);
        true
    }
    GetComputerNameW(out, size) {
        let length = pc.put_text(out, 16, "PC", true);
        pc.cpu.memory.set(size, length);
        true
    }
    IsProcessorFeaturePresent(feature) {
        // The time stamp counter, SSE, SSE2 and cmpxchg8b
        matches!(feature, 2 | 6 | 8 | 10)
    }
    IsDebuggerPresent() { false }
    CheckRemoteDebuggerPresent(_process, out) {
        pc.cpu.memory.set(out, 0u32);
        true
    }
    OutputDebugStringA(text) {
        let text = pc.ansi_text(text);
        pc.note(format_args!("{}", text.trim_end()));
    }
    OutputDebugStringW(text) {
        let text = pc.wide_text(text);
        pc.note(format_args!("{}", text.trim_end()));
    }
    FatalAppExitA(_action, text) {
        let text = pc.ansi_text(text);
        Reply::End(Event::Stopped(text))
    }
    FatalAppExitW(_action, text) {
        let text = pc.wide_text(text);
        Reply::End(Event::Stopped(text))
    }
    RtlCaptureStackBackTrace(_skip, _count, _out, _sum) { 0 }
    FormatMessageA(flags, source, code, _language, out, size, _arguments) {
        pc.message_text(flags, source, code, out, size, false)
    }
    FormatMessageW(flags, source, code, _language, out, size, _arguments) {
        pc.message_text(flags, source, code, out, size, true)
    }

    GetSystemTimeAsFileTime(out) {
        let time = pc.file_time();
        pc.cpu.memory.set(out, time);
    }
    GetSystemTimePreciseAsFileTime(out) {
        let time = pc.file_time();
        pc.cpu.memory.set(out, time);
    }
    GetSystemTime(out) {
        let time = pc.file_time();
        pc.write_fields(out, fields_of(time));
    }
    GetLocalTime(out) {
        let time = pc.to_local_time(pc.file_time());
        pc.write_fields(out, fields_of(time));
    }
    SystemTimeToFileTime(fields, out) {
        let time = time_of(pc.read_fields(fields));
        pc.cpu.memory.set(out, time);
        true
    }
    FileTimeToSystemTime(time, out) {
        let time = pc.cpu.memory.u64(time);
        pc.write_fields(out, fields_of(time));
        true
    }
    FileTimeToLocalFileTime(time, out) {
        let time = pc.to_local_time(pc.cpu.memory.u64(time));
        pc.cpu.memory.set(out, time);
        true
    }
    LocalFileTimeToFileTime(time, out) {
        let time = pc.cpu.memory.u64(time);
        let ahead = pc.to_local_time(time).wrapping_sub(time);
        pc.cpu.memory.set(out, time.wrapping_sub(ahead));
        true
    }
    CompareFileTime(a, b) {
        match pc.cpu.memory.u64(a).cmp(&pc.cpu.memory.u64(b)) {
            std::cmp::Ordering::Less => -1,
            std::cmp::Ordering::Equal => 0,
            std::cmp::Ordering::Greater => 1,
        }
    }
    SystemTimeToTzSpecificLocalTime(_zone, fields, out) {
        let time = pc.to_local_time(time_of(pc.read_fields(fields)));
        pc.write_fields(out, fields_of(time));
        true
    }
    GetTimeZoneInformation(out) {
        pc.cpu.memory.fill(out, 172, 0);
        pc.cpu.memory.set(out, -pc.kernel.start.zone);
        // Without daylight saving time
        0
    }

    EncodePointer(pointer) { pointer }
    DecodePointer(pointer) { pointer }
    EncodeSystemPointer(pointer) { pointer }
    DecodeSystemPointer(pointer) { pointer }
    InterlockedIncrement(at) { pc.interlocked(at, |n| n.wrapping_add(1)).1 }
    InterlockedDecrement(at) { pc.interlocked(at, |n| n.wrapping_sub(1)).1 }
    InterlockedExchange(at, value) { pc.interlocked(at, |_| value).0 }
    InterlockedExchangeAdd(at, value) { pc.interlocked(at, |n| n.wrapping_add(value)).0 }
    InterlockedCompareExchange(at, value, expected) {
        pc.interlocked(at, |n| if n == expected { value } else { n }).0
    }
    MulDiv(a, b, c) {
        let (a, b, c) = (i64::from(a as i32), i64::from(b as i32), i64::from(c as i32));
        match c {
            0 => -1,
            _ => {
                let (product, half) = (a * b, c.abs() / 2);
                let sign = if (product < 0) != (c < 0) { -1 } else { 1 };
                (sign * ((product.abs() + half) / c.abs())) as i32
            },
        }
    }
    Beep(_frequency, _milliseconds) { true }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        assert_eq!(days_to(1970, 1, 1), 0);
        assert_eq!(date_of(0), (1970, 1, 1));
        for days in (-200_000..200_000).step_by(37) {
            let (year, month, day) = date_of(days);
            assert_eq!(days_to(year, month, day), days);
        }
        // A Wednesday
        let fields = [2026, 12, 3, 23, 21, 5, 59, 7];
        assert_eq!(fields_of(time_of(fields)), fields);
        assert_eq!(fields_of(0), [1601, 1, 1, 1, 0, 0, 0, 0]);
    }
}
