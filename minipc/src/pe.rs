//! Programs and DLLs: puts the parts of a file where they belong in memory, and finds what's listed in it.

use crate::memory::Memory;
use std::collections::HashMap;

/// A function that a file wants from a DLL
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Name {
    Text(String),
    Ordinal(u16),
}

#[derive(Clone, Debug)]
pub struct Import {
    /// The DLL's name in lower case
    pub dll: String,
    pub name: Name,
    /// Where the function's address belongs
    pub slot: u32,
}

/// What each thread gets its own copy of
#[derive(Clone, Copy, Debug)]
pub struct ThreadData {
    /// Where the values that it starts with are
    pub start: u32,
    pub length: u32,
    /// How many zeros come after them
    pub zeros: u32,
    /// Where the module's number among those with such data belongs
    pub index: u32,
    /// Functions to call when threads start and end: a list that ends with a zero
    pub callbacks: u32,
}

/// A program or DLL in memory
#[derive(Clone, Debug, Default)]
pub struct Module {
    /// Its file name in lower case
    pub name: String,
    /// Its file name as it is
    pub file: String,
    pub base: u32,
    pub size: u32,
    /// Where it starts, or a DLL's DllMain. Zero if it has none
    pub entry: u32,
    /// How much stack threads get
    pub stack: u32,
    pub imports: Vec<Import>,
    pub thread_data: Option<ThreadData>,
    exports: HashMap<String, u32>,
    ordinals: HashMap<u16, u32>,
    /// Where the resources are, or zero
    resources: u32,
}

/// Bytes of a file. Everything outside of it reads as zero.
struct File<'a>(&'a [u8]);

impl File<'_> {
    fn u16(&self, at: usize) -> u16 {
        self.0.get(at..).and_then(|b| b.get(..2)).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]))
    }

    fn u32(&self, at: usize) -> u32 {
        u32::from(self.u16(at)) | u32::from(self.u16(at.saturating_add(2))) << 16
    }
}

/// Where a file's optional header starts, if it's a program or DLL for a 32-bit x86
fn header(file: &File) -> Result<usize, String> {
    let at = file.u32(0x3c) as usize;
    if file.0.get(..2) != Some(b"MZ") || file.0.get(at..).and_then(|b| b.get(..4)) != Some(b"PE\0\0") {
        return Err("this isn't a Windows program".into())
    }
    match (file.u16(at + 4), file.u16(at + 24)) {
        (0x14c, 0x10b) => Ok(at + 24),
        (0x8664, _) => Err("this program is for 64-bit Windows".into()),
        _ => Err("this program isn't for an x86 processor".into()),
    }
}

/// Where a file wants to be, and how much room it takes
pub fn place(data: &[u8]) -> Result<(u32, u32), String> {
    let file = File(data);
    let header = header(&file)?;
    Ok((file.u32(header + 28), file.u32(header + 56)))
}

/// Whether a file has code for .NET instead of for the processor
pub fn is_dotnet(data: &[u8]) -> bool {
    let file = File(data);
    header(&file).map_or(false, |header| file.u32(header + 92) > 14 && file.u32(header + 96 + 8 * 14) != 0)
}

/// Puts a file in memory at `base`, where there has to be room for it that's all zeros
pub fn load(memory: &mut Memory, data: &[u8], name: &str, base: u32) -> Result<Module, String> {
    let file = File(data);
    let header = header(&file)?;
    let (wanted, size) = place(data)?;
    if !memory.has(base, size as usize) {
        return Err("this program is too large".into())
    }
    let headers = data.len().min(file.u32(header + 60) as usize).min(size as usize);
    memory.write(base, &data[..headers]);
    // Its parts. What's longer in memory than in the file is zeros there.
    let (sections, first) = (file.u16(header - 18), header + usize::from(file.u16(header - 4)));
    for at in (0..usize::from(sections)).map(|n| first + 40 * n) {
        let (length, address) = (file.u32(at + 8), file.u32(at + 12));
        let (stored, from) = (file.u32(at + 16), file.u32(at + 20) as usize);
        let length = if length == 0 { stored } else { stored.min(length) } as usize;
        let part = data.get(from..).map_or(&[][..], |rest| &rest[..length.min(rest.len())]);
        if address as usize + part.len() > size as usize {
            return Err("this program is damaged".into())
        }
        memory.write(base + address, part);
    }
    let directory = |n: usize| match file.u32(header + 96 + 8 * n) {
        0 => 0,
        _ if n as u32 >= file.u32(header + 92) => 0,
        address => base.wrapping_add(address),
    };
    let entry = file.u32(header + 16);
    let mut module = Module {
        name: name.to_lowercase(),
        file: name.into(),
        base,
        size,
        entry: if entry == 0 { 0 } else { base + entry },
        stack: file.u32(header + 72),
        resources: directory(2),
        ..Module::default()
    };
    if base != wanted {
        relocate(memory, directory(5), base, wanted)?;
    }
    module.read_exports(memory, directory(0));
    module.read_imports(memory, directory(1));
    let thread_data = directory(9);
    if thread_data != 0 {
        let field = |n: u32| memory.u32(thread_data + 4 * n);
        module.thread_data = Some(ThreadData {
            start: field(0),
            length: field(1).wrapping_sub(field(0)),
            zeros: field(4),
            index: field(2),
            callbacks: field(3),
        });
    }
    if memory.take_fault().is_some() {
        return Err("this program is damaged".into())
    }
    Ok(module)
}

/// Changes the addresses in a module for another place than the one it was made for
fn relocate(memory: &mut Memory, mut at: u32, base: u32, wanted: u32) -> Result<(), String> {
    if at == 0 {
        return Err(format!("this program can only run at the address {:x}", wanted))
    }
    let by = base.wrapping_sub(wanted);
    loop {
        let (page, length) = (memory.u32(at), memory.u32(at + 4));
        if length < 8 || memory.has_fault() {
            return Ok(())
        }
        for entry in (at + 8..at + length).step_by(2) {
            let entry = memory.u16(entry);
            let place = base.wrapping_add(page).wrapping_add(u32::from(entry & 0xfff));
            // (The other kind is for filling a block up to four bytes)
            if entry >> 12 == 3 {
                let address = memory.u32(place).wrapping_add(by);
                memory.set(place, address);
            }
        }
        at += length;
    }
}

/// Names here have no letters outside of ASCII
fn text(memory: &Memory, address: u32) -> String {
    String::from_utf8_lossy(memory.text(address)).into_owned()
}

impl Module {
    fn read_exports(&mut self, memory: &Memory, at: u32) {
        if at == 0 {
            return
        }
        let field = |offset| memory.u32(at + offset);
        let (first, functions, names) = (field(16), field(20), field(24));
        let addresses = self.base + field(28);
        for n in 0..functions.min(0x1_0000) {
            let address = memory.u32(addresses + 4 * n);
            if address != 0 {
                self.ordinals.insert((first + n) as u16, self.base + address);
            }
        }
        let (list, numbers) = (self.base + field(32), self.base + field(36));
        for n in 0..names.min(0x1_0000) {
            let name = text(memory, self.base + memory.u32(list + 4 * n));
            let address = memory.u32(addresses + 4 * u32::from(memory.u16(numbers + 2 * n)));
            self.exports.insert(name, self.base + address);
        }
    }

    fn read_imports(&mut self, memory: &Memory, mut at: u32) {
        while at != 0 && !memory.has_fault() {
            let (names, dll, slots) = (memory.u32(at), memory.u32(at + 12), memory.u32(at + 16));
            if dll == 0 {
                break
            }
            let dll = text(memory, self.base + dll).to_lowercase();
            // (Some linkers only make the list that the addresses are written over)
            let names = self.base + if names == 0 { slots } else { names };
            for n in 0.. {
                let name = match memory.u32(names + 4 * n) {
                    0 => break,
                    number if number >> 31 != 0 => Name::Ordinal(number as u16),
                    address => Name::Text(text(memory, self.base + address + 2)),
                };
                self.imports.push(Import { dll: dll.clone(), name, slot: self.base + slots + 4 * n });
            }
            at += 20;
        }
    }

    /// The address of a function that it has for others
    pub fn export(&self, name: &Name) -> Option<u32> {
        match name {
            Name::Text(name) => self.exports.get(name).copied(),
            Name::Ordinal(number) => self.ordinals.get(number).copied(),
        }
    }

    pub fn contains(&self, address: u32) -> bool {
        address.wrapping_sub(self.base) < self.size
    }

    /// Where a resource is, and how long. Kinds and names are numbers (5 is a dialog, 16 the version), or else
    /// `resource_named` finds them. It's taken in the first language there is.
    pub fn resource(&self, memory: &Memory, kind: u32, name: u32) -> Option<(u32, u32)> {
        let names = self.resource_entry(memory, self.resources, |entry| entry == kind)?;
        self.resource_data(memory, names, |entry| entry == name)
    }

    pub fn resource_named(&self, memory: &Memory, kind: u32, name: &[u16]) -> Option<(u32, u32)> {
        let names = self.resource_entry(memory, self.resources, |entry| entry == kind)?;
        self.resource_data(memory, names, |entry| {
            let at = self.resources.wrapping_add(entry & !(1 << 31));
            let upper = |c: u16| u8::try_from(c).map_or(c, |c| c.to_ascii_uppercase().into());
            entry >> 31 != 0
                && usize::from(memory.u16(at)) == name.len()
                && name.iter().zip(1..).all(|(&c, n)| upper(memory.u16(at + 2 * n)) == upper(c))
        })
    }

    fn resource_data(&self, memory: &Memory, names: u32, name: impl Fn(u32) -> bool) -> Option<(u32, u32)> {
        let languages = self.resource_entry(memory, names, name)?;
        let data = self.resource_entry(memory, languages, |_| true)?;
        Some((self.base.checked_add(memory.u32(data))?, memory.u32(data + 4)))
    }

    /// What the first entry with the right name or number in a table of the resources leads to
    fn resource_entry(&self, memory: &Memory, table: u32, right: impl Fn(u32) -> bool) -> Option<u32> {
        if self.resources == 0 {
            return None
        }
        let entries = u32::from(memory.u16(table + 12)) + u32::from(memory.u16(table + 14));
        let entry = (0..entries).map(|n| table + 16 + 8 * n).find(|&at| right(memory.u32(at)))?;
        Some(self.resources.wrapping_add(memory.u32(entry + 4) & !(1 << 31)))
    }
}
