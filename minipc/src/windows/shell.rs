//! Small parts of many DLLs, of which programs use hardly anything.

use super::{error, files::known_folder, functions, Pc};

const NOT_THERE: u32 = 0x8000_4005; // E_FAIL
const CLASS_NOT_REGISTERED: u32 = 0x8004_0154;

/// A handle for things to draw with. Nothing is drawn that way.
const TOOL: u32 = 0x1_0031;

functions! { GDI_FUNCTIONS, stdcall, pc:
    CreateFontA(_h, _w, _angle, _turn, _weight, _i, _u, _s, _set, _out, _clip, _quality, _pitch, _name) { TOOL }
    CreateFontW(_h, _w, _angle, _turn, _weight, _i, _u, _s, _set, _out, _clip, _quality, _pitch, _name) { TOOL }
    CreateFontIndirectA(_font) { TOOL }
    CreateFontIndirectW(_font) { TOOL }
    CreateSolidBrush(_color) { TOOL }
    GetStockObject(_n) { TOOL }
    SelectObject(_context, _object) { TOOL }
    DeleteObject(_object) { true }
    CreateCompatibleDC(_context) { TOOL }
    DeleteDC(_context) { true }
    SetBkMode(_context, _mode) { 1 }
    SetBkColor(_context, _color) { 0 }
    SetTextColor(_context, _color) { 0 }
    GetDeviceCaps(_context, what) {
        match what {
            8 | 118 => 1920,
            10 | 117 => 1080,
            // Bits of a pixel, and pixels to an inch
            12 => 32,
            14 => 1,
            88 | 90 => 96,
            116 => 60,
            _ => 0,
        }
    }
}

functions! { GDIPLUS_FUNCTIONS, stdcall, pc:
    GdiplusStartup(token, _input, _output) {
        pc.cpu.memory.set(token, 1u32);
        0
    }
    GdiplusShutdown(_token) {}
}

functions! { REGISTRY_FUNCTIONS, stdcall, pc:
    RegOpenKeyA(_key, _name, _out) { error::FILE_NOT_FOUND }
    RegOpenKeyExA(_key, _name, _options, _access, _out) { error::FILE_NOT_FOUND }
    RegOpenKeyExW(_key, _name, _options, _access, _out) { error::FILE_NOT_FOUND }
    RegCreateKeyExA(_key, _name, _reserved, _class, _options, _access, _security, _out, _how) { error::ACCESS_DENIED }
    RegCreateKeyExW(_key, _name, _reserved, _class, _options, _access, _security, _out, _how) { error::ACCESS_DENIED }
    RegQueryValueExA(_key, _name, _reserved, _kind, _data, _length) { error::FILE_NOT_FOUND }
    RegQueryValueExW(_key, _name, _reserved, _kind, _data, _length) { error::FILE_NOT_FOUND }
    RegSetValueExA(_key, _name, _reserved, _kind, _data, _length) { error::ACCESS_DENIED }
    RegSetValueExW(_key, _name, _reserved, _kind, _data, _length) { error::ACCESS_DENIED }
    RegCloseKey(_key) { 0 }
    GetUserNameA(out, size) {
        let length = pc.cpu.memory.u32(size);
        let written = pc.put_text(out, length, "Player", false);
        pc.cpu.memory.set(size, written + 1);
        true
    }
    GetUserNameW(out, size) {
        let length = pc.cpu.memory.u32(size);
        let written = pc.put_text(out, length, "Player", true);
        pc.cpu.memory.set(size, written + 1);
        true
    }
}

functions! { SHELL_FUNCTIONS, stdcall, pc:
    SHGetFolderPathA(_window, folder, _token, _flags, out) {
        match known_folder(folder) {
            Some(path) => {
                pc.put_text(out, 260, path, false);
                0
            },
            None => NOT_THERE,
        }
    }
    SHGetFolderPathW(_window, folder, _token, _flags, out) {
        match known_folder(folder) {
            Some(path) => {
                pc.put_text(out, 260, path, true);
                0
            },
            None => NOT_THERE,
        }
    }
    SHGetSpecialFolderPathA(_window, out, folder, _create) {
        known_folder(folder).map(|path| pc.put_text(out, 260, path, false)).is_some()
    }
    SHGetSpecialFolderPathW(_window, out, folder, _create) {
        known_folder(folder).map(|path| pc.put_text(out, 260, path, true)).is_some()
    }
    ShellExecuteA(_window, _what, file, _parameters, _folder, _show) {
        // Links lead nowhere, because the player stays offline. More than 32 means that it worked.
        let file = if file == 0 { String::new() } else { pc.ansi_text(file) };
        pc.log(format_args!("the program wanted to open {}", file));
        33
    }
    ShellExecuteW(_window, _what, file, _parameters, _folder, _show) {
        let file = if file == 0 { String::new() } else { pc.wide_text(file) };
        pc.log(format_args!("the program wanted to open {}", file));
        33
    }
    DragAcceptFiles(_window, _accept) {}
    CommandLineToArgvW(_line, count) {
        // There's only ever the name of the program
        pc.cpu.memory.set(count, 1u32);
        let path = format!("{}\\{}", super::GAME_FOLDER, pc.modules[0].file);
        let text = pc.new_wide_text(&path);
        let list = pc.allocate_zeroed(8);
        pc.cpu.memory.set(list, text);
        list
    }
}

functions! { OLE_FUNCTIONS, stdcall, pc:
    CoInitialize(_reserved) { 0 }
    CoInitializeEx(_reserved, _how) { 0 }
    CoUninitialize() {}
    OleInitialize(_reserved) { 0 }
    OleUninitialize() {}
    CoCreateInstance(_class, _outer, _context, _interface, out) {
        pc.cpu.memory.set(out, 0u32);
        CLASS_NOT_REGISTERED
    }
    CoTaskMemAlloc(size) { pc.allocate(size) }
    CoTaskMemFree(block) {
        pc.free(block);
    }
}

functions! { OLEAUT_FUNCTIONS, stdcall, pc:
    SysAllocString(text) {
        if text == 0 {
            0
        } else {
            // The length in bytes comes in front of it
            let letters = pc.cpu.memory.wide(text);
            let block = pc.allocate(2 * letters.len() as u32 + 6);
            pc.cpu.memory.set(block, 2 * letters.len() as u32);
            pc.cpu.memory.write_wide(block + 4, &letters);
            block + 4
        }
    }
    SysFreeString(text) {
        if text != 0 {
            pc.free(text - 4);
        }
    }
    SysStringLen(text) { if text == 0 { 0 } else { pc.cpu.memory.u32(text - 4) / 2 } }
    VariantInit(variant) { pc.cpu.memory.fill(variant, 16, 0) }
    VariantClear(variant) {
        pc.cpu.memory.fill(variant, 16, 0);
        0
    }
}

functions! { COMCTL_FUNCTIONS, stdcall, pc:
    InitCommonControls() {}
    InitCommonControlsEx(_which) { true }
}

functions! { COMDLG_FUNCTIONS, stdcall, pc:
    // As if they were closed without choosing a file
    GetOpenFileNameA(_about) { false }
    GetOpenFileNameW(_about) { false }
    GetSaveFileNameA(_about) { false }
    GetSaveFileNameW(_about) { false }
    CommDlgExtendedError() { 0 }
}

impl Pc {
    /// The version information of the program itself, which is the only one that anyone asks for
    fn version_information(&self) -> Option<(u32, u32)> {
        const VERSION: u32 = 16;
        self.modules[0].resource(&self.cpu.memory, VERSION, 1)
    }

    /// Finds a value in version information by its path, such as \StringFileInfo\041104b0\FileVersion. It gives where
    /// the value is and how long.
    fn version_value(&self, block: u32, path: &str) -> Option<(u32, u32)> {
        let memory = &self.cpu.memory;
        let mut node = block;
        let mut parts = path.split('\\').filter(|part| !part.is_empty());
        loop {
            let (length, value_length) = (u32::from(memory.u16(node)), u32::from(memory.u16(node + 2)));
            let is_text = memory.u16(node + 4) == 1;
            let align = |at: u32| at + ((at - block).wrapping_neg() & 3);
            let value = align(node + 6 + 2 * (memory.wide(node + 6).len() as u32 + 1));
            let Some(part) = parts.next() else { return (value_length > 0).then_some((value, value_length)) };
            let mut child = align(value + if is_text { 2 * value_length } else { value_length });
            loop {
                let its_length = u32::from(memory.u16(child));
                if child >= node + length || its_length == 0 {
                    return None
                }
                if memory.wide_string(child + 6).eq_ignore_ascii_case(part) {
                    break
                }
                child = align(child + its_length);
            }
            node = child;
        }
    }
}

functions! { VERSION_FUNCTIONS, stdcall, pc:
    GetFileVersionInfoSizeA(_path, handle) {
        if handle != 0 {
            pc.cpu.memory.set(handle, 0u32);
        }
        pc.version_information().map_or(0, |(_, length)| length)
    }
    GetFileVersionInfoSizeW(_path, handle) {
        if handle != 0 {
            pc.cpu.memory.set(handle, 0u32);
        }
        pc.version_information().map_or(0, |(_, length)| length)
    }
    GetFileVersionInfoA(_path, _handle, size, out) {
        let found = pc.version_information();
        if let Some((at, length)) = found {
            pc.cpu.memory.copy(at, out, length.min(size) as usize);
        }
        found.is_some()
    }
    GetFileVersionInfoW(_path, _handle, size, out) {
        let found = pc.version_information();
        if let Some((at, length)) = found {
            pc.cpu.memory.copy(at, out, length.min(size) as usize);
        }
        found.is_some()
    }
    VerQueryValueA(block, path, out, length) {
        let found = pc.version_value(block, &pc.ansi_text(path));
        if let Some((value, its_length)) = found {
            pc.cpu.memory.set(out, value);
            if length != 0 {
                pc.cpu.memory.set(length, its_length);
            }
        }
        found.is_some()
    }
    VerQueryValueW(block, path, out, length) {
        let found = pc.version_value(block, &pc.wide_text(path));
        if let Some((value, its_length)) = found {
            pc.cpu.memory.set(out, value);
            if length != 0 {
                pc.cpu.memory.set(length, its_length);
            }
        }
        found.is_some()
    }
}

functions! { DEBUG_FUNCTIONS, stdcall, pc:
    MiniDumpWriteDump(_process, _id, _file, _kind, _exception, _streams, _callback) { false }
    SymInitialize(_process, _path, _all) { false }
    SymCleanup(_process) { true }
    SymSetOptions(_options) { 0 }
    SymFromAddr(_process, _low, _high, _offset, _symbol) { false }
    ImageNtHeader(base) { base + pc.cpu.memory.u32(base + 0x3c) }
}
