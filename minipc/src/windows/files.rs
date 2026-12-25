//! Files in the folders that the program can use.
//!
//! The program sees a disk C: that has only a few folders on it: its own one and those for saves (see `game_folders`).
//! Everything else isn't there, and no path leads out of them. As on Windows, it doesn't matter whether letters in
//! names are upper or lower case.

use super::{error, functions, threads::Object, Pc, GAME_FOLDER, ROAMING_FOLDER, TEMP_FOLDER};
use std::{
    collections::{HashMap, VecDeque},
    ffi::OsString,
    fs,
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

/// A folder that the program sees, and where it really is. That doesn't have to exist until something is saved there.
#[derive(Clone, Debug)]
pub struct Folder {
    pub name: String,
    pub real: PathBuf,
}

/// Where the DLLs of Windows are
pub(super) const SYSTEM_FOLDER: &str = r"C:\Windows\system32";

pub(super) struct Files {
    folders: Vec<(Vec<String>, PathBuf)>,
    /// The parts of the current folder's path, after the C:
    current: Vec<String>,
    /// What's in folders where a name wasn't found right away, by the names in lower case
    listings: HashMap<PathBuf, HashMap<String, OsString>>,
    /// The handles for input, output and errors, once the program has set them
    standard: [Option<u32>; 3],
    temporary: u32,
}

pub(super) struct OpenFile {
    file: fs::File,
    /// Its path in lower case
    path: String,
    read: bool,
    write: bool,
    /// What others may do with it while it's open
    share: u32,
    /// It goes away when it's closed
    delete: Option<PathBuf>,
}

impl Drop for OpenFile {
    fn drop(&mut self) {
        if let Some(path) = &self.delete {
            let _ = fs::remove_file(path);
        }
    }
}

/// What FindNextFile finds next
pub(super) type Search = VecDeque<(String, Found)>;

#[derive(Clone, Copy, Debug)]
pub(super) struct Found {
    folder: bool,
    size: u64,
    /// When it was changed, in steps of 100 ns since 1601
    time: u64,
}

impl Found {
    fn attributes(&self) -> u32 {
        const FOLDER: u32 = 0x10;
        const ARCHIVE: u32 = 0x20;
        if self.folder { FOLDER } else { ARCHIVE }
    }

    /// A folder that's always there
    const FOLDER: Self = Self { folder: true, size: 0, time: 132_000_000_000_000_000 };
}

impl From<fs::Metadata> for Found {
    fn from(data: fs::Metadata) -> Self {
        let changed = data.modified().unwrap_or(UNIX_EPOCH);
        let since_1970 = changed.duration_since(UNIX_EPOCH).unwrap_or_default();
        let time = 116_444_736_000_000_000 + (since_1970.as_nanos() / 100) as u64;
        Self { folder: data.is_dir(), size: if data.is_dir() { 0 } else { data.len() }, time }
    }
}

/// The parts of a path without those that lead nowhere or back
fn add_parts(parts: &mut Vec<String>, path: &str) {
    for part in path.split(['\\', '/']) {
        match part {
            "" | "." => (),
            ".." => drop(parts.pop()),
            // (Dots and spaces at the end don't count)
            _ => parts.push(part.trim_end_matches(['.', ' ']).to_string()),
        }
    }
}

/// Whether a file can have this name at all. Some names stand for devices.
fn is_allowed(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end().to_uppercase();
    let port = stem.strip_prefix("COM").or(stem.strip_prefix("LPT"));
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || port.map_or(false, |number| stem.len() == 4 && number.ends_with(|c: char| c.is_numeric()));
    !name.is_empty() && !device && !name.contains(|c: char| c < ' ' || "<>:\"|?*\\/".contains(c))
}

/// Whether a name fits a pattern with * and ?
fn fits(name: &[char], pattern: &[char]) -> bool {
    match pattern.split_first() {
        None => name.is_empty(),
        Some(('*', rest)) => (0..=name.len()).any(|n| fits(&name[n..], rest)),
        // (At the end of a name it also stands for nothing)
        Some(('?', rest)) => if name.is_empty() { fits(name, rest) } else { fits(&name[1..], rest) },
        Some((letter, rest)) => name.first() == Some(letter) && fits(&name[1..], rest),
    }
}

impl Files {
    pub fn new(folders: Vec<Folder>) -> Self {
        let parts = |name: &str| {
            let mut parts = Vec::new();
            add_parts(&mut parts, name.get(2..).unwrap_or_default());
            parts
        };
        Self {
            current: parts(GAME_FOLDER),
            folders: folders.into_iter().map(|folder| (parts(&folder.name), folder.real)).collect(),
            listings: HashMap::new(),
            standard: [None; 3],
            temporary: 0,
        }
    }

    /// The parts of a path after the C:, or none if it's on another disk
    fn resolve(&self, path: &str) -> Option<Vec<String>> {
        let path = path.strip_prefix(r"\\?\").unwrap_or(path);
        if path.starts_with(r"\\") || path.starts_with("//") {
            return None
        }
        let rest = match path.as_bytes() {
            [b'C' | b'c', b':', ..] => &path[2..],
            [_, b':', ..] => return None,
            _ => path,
        };
        let from_root = rest.starts_with(['\\', '/']);
        let mut parts = if from_root { Vec::new() } else { self.current.clone() };
        add_parts(&mut parts, rest);
        Some(parts)
    }

    fn text(parts: &[String]) -> String {
        format!("C:\\{}", parts.join("\\"))
    }

    /// Where something in one of the folders really is or would be
    fn real(&mut self, parts: &[String]) -> Option<PathBuf> {
        let same = |a: &String, b: &String| a.to_lowercase() == b.to_lowercase();
        let inside = |(name, _): &&(Vec<String>, PathBuf)| {
            name.len() <= parts.len() && name.iter().zip(parts).all(|(a, b)| same(a, b))
        };
        let (name, real) = self.folders.iter().find(inside)?;
        let (mut real, count) = (real.clone(), name.len());
        for part in &parts[count..] {
            if !is_allowed(part) {
                return None
            }
            real = self.child(&real, part);
        }
        Some(real)
    }

    /// Something in a folder, in upper or lower case
    fn child(&mut self, folder: &Path, name: &str) -> PathBuf {
        let path = folder.join(name);
        if cfg!(windows) || path.symlink_metadata().is_ok() {
            return path
        }
        let listing = self.listings.entry(folder.into()).or_insert_with(|| {
            let entries = fs::read_dir(folder).into_iter().flatten().flatten();
            entries.map(|entry| (entry.file_name().to_string_lossy().to_lowercase(), entry.file_name())).collect()
        });
        listing.get(&name.to_lowercase()).map_or(path, |name| folder.join(name))
    }

    /// Whether this is one of the folders that are always there, or leads to one
    fn is_fixed(&self, parts: &[String]) -> bool {
        self.folders.iter().any(|(name, _)| {
            parts.len() <= name.len() && parts.iter().zip(name).all(|(a, b)| a.to_lowercase() == b.to_lowercase())
        })
    }

    fn find(&mut self, parts: &[String]) -> Option<Found> {
        let real = self.real(parts).and_then(|path| fs::metadata(path).ok()).map(Found::from);
        real.or_else(|| self.is_fixed(parts).then_some(Found::FOLDER))
    }

    /// The error if something isn't there
    fn missing(&mut self, parts: &[String]) -> u32 {
        match parts.split_last() {
            Some((_, folder)) if self.find(folder).map_or(false, |found| found.folder) => error::FILE_NOT_FOUND,
            _ => error::PATH_NOT_FOUND,
        }
    }

    /// Where to make something new. Its folder has to be there already.
    fn place_for(&mut self, parts: &[String]) -> Result<PathBuf, u32> {
        let (name, folder) = parts.split_last().ok_or(error::ACCESS_DENIED)?;
        if !self.find(folder).map_or(false, |found| found.folder) {
            return Err(error::PATH_NOT_FOUND)
        }
        if !is_allowed(name) {
            return Err(error::INVALID_NAME)
        }
        let path = self.real(parts).ok_or(error::ACCESS_DENIED)?;
        if let Some(folder) = path.parent().filter(|folder| !folder.exists()) {
            fs::create_dir_all(folder).map_err(error_code)?;
        }
        self.listings.clear();
        Ok(path)
    }

    /// What's in a folder, in the order that Windows gives it
    fn list(&mut self, parts: &[String]) -> Vec<(String, Found)> {
        let entries = self.real(parts).and_then(|path| fs::read_dir(path).ok()).into_iter().flatten().flatten();
        let mut names: Vec<(String, Found)> = entries
            .filter_map(|entry| Some((entry.file_name().into_string().ok()?, fs::metadata(entry.path()).ok()?.into())))
            .collect();
        for (name, _) in &self.folders {
            let is_inside = self.is_fixed(parts) && parts.iter().zip(name).all(|(a, b)| a == b);
            if let Some(next) = name.get(parts.len()).filter(|_| is_inside) {
                if !names.iter().any(|(known, _)| known.eq_ignore_ascii_case(next)) {
                    names.push((next.clone(), Found::FOLDER));
                }
            }
        }
        names.sort_by_cached_key(|(name, _)| name.to_uppercase());
        names
    }
}

fn error_code(problem: std::io::Error) -> u32 {
    use std::io::ErrorKind;
    match problem.kind() {
        ErrorKind::NotFound => error::FILE_NOT_FOUND,
        ErrorKind::AlreadyExists => error::ALREADY_EXISTS,
        _ => error::ACCESS_DENIED,
    }
}

/// What others may do with an open file
const SHARE_READ: u32 = 1;
const SHARE_WRITE: u32 = 2;
const SHARE_DELETE: u32 = 4;

const INVALID: u32 = u32::MAX;

impl Pc {
    /// The contents of a file that a DLL's name leads to
    pub(super) fn read_file(&mut self, path: &str) -> Option<Vec<u8>> {
        let mut own = self.files.resolve(GAME_FOLDER)?;
        add_parts(&mut own, path);
        let places = [(!path.contains(['\\', '/', ':'])).then_some(own), self.files.resolve(path)];
        places.into_iter().flatten().find_map(|parts| fs::read(self.files.real(&parts)?).ok())
    }

    /// Whether any part of the program has this file open in a way that forbids this
    fn is_shared(&self, path: &str, read: bool, write: bool, delete: bool) -> bool {
        self.threads.objects().all(|object| match object {
            Object::File(open) if open.path == path => {
                (!read || open.share & SHARE_READ != 0)
                    && (!write || open.share & SHARE_WRITE != 0)
                    && (!delete || open.share & SHARE_DELETE != 0)
            },
            _ => true,
        })
    }

    fn open_file(&mut self, path: &str, access: u32, share: u32, how: u32, flags: u32) -> Result<u32, u32> {
        const NEW: u32 = 1;
        const ALWAYS_NEW: u32 = 2;
        const EXISTING: u32 = 3;
        const ALWAYS: u32 = 4;
        const EMPTIED: u32 = 5;
        const DELETE_ON_CLOSE: u32 = 0x400_0000;
        const FOLDERS_TOO: u32 = 0x200_0000;
        let read = access & 0x9000_0001 != 0;
        let write = access & 0x5000_0006 != 0;
        let parts = self.files.resolve(path).ok_or(error::PATH_NOT_FOUND)?;
        let found = self.files.find(&parts);
        let place = match found {
            Some(Found { folder: true, .. }) if flags & FOLDERS_TOO == 0 => return Err(error::ACCESS_DENIED),
            Some(_) if how == NEW => return Err(error::FILE_EXISTS),
            Some(_) => self.files.real(&parts).ok_or(error::ACCESS_DENIED)?,
            None if how == EXISTING || how == EMPTIED => return Err(self.files.missing(&parts)),
            None => self.files.place_for(&parts)?,
        };
        let key = Files::text(&parts).to_lowercase();
        // Both this one and those before have to allow what the others do
        let others = self.threads.objects().filter_map(|object| match object {
            Object::File(open) if open.path == key => Some((open.read, open.write)),
            _ => None,
        });
        let allowed = others.fold(true, |all, (reads, writes)| {
            all && (!reads || share & SHARE_READ != 0) && (!writes || share & SHARE_WRITE != 0)
        });
        if !allowed || !self.is_shared(&key, read, write, false) {
            return Err(error::SHARING_VIOLATION)
        }
        let empty = matches!(how, ALWAYS_NEW | EMPTIED);
        let file = fs::OpenOptions::new()
            // (A file that's only written may have to be read for the reports about bugs)
            .read(true)
            .write(write || found.is_none() || empty)
            .create(found.is_none())
            .truncate(empty)
            .open(&place)
            .map_err(error_code)?;
        let delete = (flags & DELETE_ON_CLOSE != 0).then_some(place);
        let file = OpenFile { file, path: key, read, write, share, delete };
        let there = found.is_some() && matches!(how, ALWAYS_NEW | ALWAYS);
        self.set_last_error(if there { error::ALREADY_EXISTS } else { 0 });
        Ok(self.threads.add_object(Object::File(file)))
    }

    fn create_file(&mut self, path: &str, access: u32, share: u32, how: u32, flags: u32) -> u32 {
        match self.open_file(path, access, share, how, flags) {
            Ok(handle) => handle,
            Err(error) => {
                self.note(format_args!("{} can't be opened: error {}", path, error));
                self.fail(error, INVALID)
            },
        }
    }

    /// For functions that only say whether they worked
    fn done(&mut self, result: Result<(), u32>) -> bool {
        match result {
            Ok(()) => true,
            Err(error) => {
                self.set_last_error(error);
                false
            },
        }
    }

    fn look_up(&mut self, path: &str) -> Result<Found, u32> {
        let parts = self.files.resolve(path).ok_or(error::PATH_NOT_FOUND)?;
        self.files.find(&parts).ok_or_else(|| self.files.missing(&parts))
    }

    fn attributes(&mut self, path: &str) -> u32 {
        match self.look_up(path) {
            Ok(found) => found.attributes(),
            Err(error) => self.fail(error, INVALID),
        }
    }

    /// Writes what's in WIN32_FILE_ATTRIBUTE_DATA, which other structures start with, too
    fn write_attributes(&mut self, out: u32, found: &Found) {
        let memory = &mut self.cpu.memory;
        memory.set(out, found.attributes());
        for n in 0..3 {
            memory.set(out + 4 + 8 * n, found.time as u32);
            memory.set(out + 8 + 8 * n, (found.time >> 32) as u32);
        }
        memory.set(out + 28, (found.size >> 32) as u32);
        memory.set(out + 32, found.size as u32);
    }

    fn attributes_to(&mut self, path: &str, out: u32) -> bool {
        match self.look_up(path) {
            Ok(found) => {
                self.write_attributes(out, &found);
                true
            },
            Err(error) => self.fail(error, 0) != 0,
        }
    }

    fn delete_file(&mut self, path: &str) -> Result<(), u32> {
        let parts = self.files.resolve(path).ok_or(error::PATH_NOT_FOUND)?;
        match self.files.find(&parts) {
            None => Err(self.files.missing(&parts)),
            Some(found) if found.folder => Err(error::ACCESS_DENIED),
            Some(_) if !self.is_shared(&Files::text(&parts).to_lowercase(), false, false, true) => {
                Err(error::SHARING_VIOLATION)
            },
            Some(_) => {
                self.files.listings.clear();
                fs::remove_file(self.files.real(&parts).ok_or(error::ACCESS_DENIED)?).map_err(error_code)
            },
        }
    }

    fn move_file(&mut self, from: &str, to: &str, replace: bool, copy: bool) -> Result<(), u32> {
        let from = self.files.resolve(from).ok_or(error::PATH_NOT_FOUND)?;
        let to = self.files.resolve(to).ok_or(error::PATH_NOT_FOUND)?;
        let found = self.files.find(&from).ok_or_else(|| self.files.missing(&from))?;
        let keys = [&from, &to].map(|parts| Files::text(parts).to_lowercase());
        if !copy && keys[0] != keys[1] && !self.is_shared(&keys[0], false, false, true) {
            return Err(error::SHARING_VIOLATION)
        }
        match self.files.find(&to) {
            Some(_) if keys[0] == keys[1] => (),
            Some(there) if there.folder || found.folder => return Err(error::ACCESS_DENIED),
            Some(_) if !replace => return Err(if copy { error::FILE_EXISTS } else { error::ALREADY_EXISTS }),
            Some(_) if !self.is_shared(&keys[1], false, copy, !copy) => return Err(error::SHARING_VIOLATION),
            _ => (),
        }
        let source = self.files.real(&from).ok_or(error::ACCESS_DENIED)?;
        let mut target = self.files.place_for(&to)?;
        if keys[0] == keys[1] {
            // Only letters change between upper and lower case
            target = source.with_file_name(to.last().map_or("", |name| name.as_str()));
        }
        let result = if copy { fs::copy(source, target).map(drop) } else { fs::rename(source, target) };
        self.files.listings.clear();
        result.map_err(error_code)
    }

    fn create_folder(&mut self, path: &str) -> Result<(), u32> {
        let parts = self.files.resolve(path).ok_or(error::PATH_NOT_FOUND)?;
        if self.files.find(&parts).is_some() {
            return Err(error::ALREADY_EXISTS)
        }
        let place = self.files.place_for(&parts)?;
        fs::create_dir(place).map_err(error_code)
    }

    fn remove_folder(&mut self, path: &str) -> Result<(), u32> {
        let parts = self.files.resolve(path).ok_or(error::PATH_NOT_FOUND)?;
        match self.files.find(&parts) {
            None => return Err(self.files.missing(&parts)),
            Some(found) if !found.folder => return Err(error::DIRECTORY),
            Some(_) if self.files.is_fixed(&parts) => return Err(error::ACCESS_DENIED),
            Some(_) => (),
        }
        if !self.files.list(&parts).is_empty() {
            return Err(error::DIR_NOT_EMPTY)
        }
        self.files.listings.clear();
        fs::remove_dir(self.files.real(&parts).ok_or(error::ACCESS_DENIED)?).map_err(error_code)
    }

    fn change_folder(&mut self, path: &str) -> Result<(), u32> {
        let parts = self.files.resolve(path).ok_or(error::PATH_NOT_FOUND)?;
        match self.files.find(&parts) {
            Some(found) if found.folder => {
                self.files.current = parts;
                Ok(())
            },
            Some(_) => Err(error::DIRECTORY),
            None => Err(self.files.missing(&parts)),
        }
    }

    fn find_files(&mut self, path: &str) -> Result<Search, u32> {
        let cut = path.rfind(['\\', '/', ':']).map_or(0, |at| at + 1);
        let (folder, pattern) = path.split_at(cut);
        let parts = self.files.resolve(folder).ok_or(error::PATH_NOT_FOUND)?;
        if !self.files.find(&parts).map_or(false, |found| found.folder) {
            return Err(error::PATH_NOT_FOUND)
        }
        let pattern: Vec<char> = if pattern == "*.*" { "*".into() } else { pattern.to_uppercase() }.chars().collect();
        let mut names = self.files.list(&parts);
        if !parts.is_empty() {
            names.splice(0..0, [".", ".."].map(|name| (name.to_string(), Found::FOLDER)));
        }
        names.retain(|(name, _)| fits(&name.to_uppercase().chars().collect::<Vec<_>>(), &pattern));
        if names.is_empty() { Err(error::FILE_NOT_FOUND) } else { Ok(names.into()) }
    }

    fn first_file(&mut self, path: &str, out: u32, wide: bool) -> u32 {
        match self.find_files(path) {
            Ok(mut names) => {
                if let Some(first) = names.pop_front() {
                    self.write_found(out, first, wide);
                }
                self.threads.add_object(Object::Search(names))
            },
            Err(error) => self.fail(error, INVALID),
        }
    }

    fn next_file(&mut self, handle: u32, out: u32, wide: bool) -> bool {
        let next = match self.threads.object(handle) {
            Some(Object::Search(names)) => names.pop_front(),
            _ => return self.fail(error::INVALID_HANDLE, 0) != 0,
        };
        match next {
            Some(next) => {
                self.write_found(out, next, wide);
                true
            },
            None => self.fail(error::NO_MORE_FILES, 0) != 0,
        }
    }

    fn write_found(&mut self, out: u32, (name, found): (String, Found), wide: bool) {
        self.cpu.memory.fill(out, if wide { 592 } else { 320 }, 0);
        self.write_attributes(out, &found);
        // (The sizes are at the same place there)
        self.put_text(out + 44, 260, &name, wide);
    }

    fn full_path(&mut self, path: &str, size: u32, out: u32, file: u32, wide: bool) -> u32 {
        let on_other_disk = path.as_bytes().get(1) == Some(&b':') || path.starts_with(r"\\");
        let mut text = match self.files.resolve(path) {
            Some(parts) => Files::text(&parts),
            None if on_other_disk => path.replace('/', "\\"),
            None => return 0,
        };
        if path.ends_with(['\\', '/']) && !text.ends_with('\\') {
            text.push('\\');
        }
        let length = self.put_text_or_length(out, size, &text, wide);
        if length < size && file != 0 {
            let name = text.rfind('\\').map_or(0, |at| at + 1);
            let before =
                if wide { 2 * text[..name].encode_utf16().count() } else { self.to_ansi(&text[..name]).len() } as u32;
            self.cpu.memory.set(file, if name == text.len() { 0 } else { out + before });
        }
        length
    }

    fn temporary_file(&mut self, folder: &str, prefix: &str, number: u32) -> Option<(String, u32)> {
        let prefix: String = prefix.chars().take(3).collect();
        let mut n = number & 0xffff;
        loop {
            if number == 0 {
                self.files.temporary = self.files.temporary % 0xffff + 1;
                n = self.files.temporary;
            }
            let path = format!("{}\\{}{:X}.tmp", folder.trim_end_matches(['\\', '/']), prefix, n);
            if number != 0 {
                return Some((path, n))
            }
            match self.open_file(&path, 0x4000_0000, 0, 1, 0) {
                Ok(handle) => {
                    self.threads.close(handle);
                    return Some((path, n))
                },
                Err(error::FILE_EXISTS) => (),
                Err(error) => {
                    self.set_last_error(error);
                    return None
                },
            }
        }
    }

    /// One of the handles for input (-10), output (-11) and errors (-12)
    fn standard_handle(&mut self, which: u32) -> u32 {
        let n = (-10i32).wrapping_sub(which as i32) as usize;
        let console = self.console && n > 0;
        match self.files.standard.get(n) {
            Some(Some(handle)) => *handle,
            // Programs with windows don't have any, unless they're given a console
            Some(None) if console => {
                let handle = self.threads.add_object(Object::Console);
                self.files.standard[n] = Some(handle);
                handle
            },
            Some(None) => 0,
            None => INVALID,
        }
    }

    fn write_console(&mut self, text: &str) {
        for line in text.lines().filter(|line| !line.trim().is_empty()) {
            self.log(format_args!("{}", line.trim_end()));
        }
    }

    fn seek(&mut self, handle: u32, by: i64, from: u32) -> Result<u64, u32> {
        let Some(Object::File(open)) = self.threads.object(handle) else { return Err(error::INVALID_HANDLE) };
        let to = match from {
            0 => SeekFrom::Start(u64::try_from(by).map_err(|_| error::NEGATIVE_SEEK)?),
            1 => SeekFrom::Current(by),
            _ => SeekFrom::End(by),
        };
        open.file.seek(to).map_err(|_| error::NEGATIVE_SEEK)
    }

    fn file_size(&mut self, handle: u32) -> Option<u64> {
        match self.threads.object(handle) {
            Some(Object::File(open)) => open.file.metadata().ok().map(|data| data.len()),
            _ => {
                self.set_last_error(error::INVALID_HANDLE);
                None
            },
        }
    }
}

/// The offset in an OVERLAPPED structure
fn offset(pc: &Pc, overlapped: u32) -> Option<u64> {
    let part = |at: u32| u64::from(pc.cpu.memory.u32(overlapped + at));
    (overlapped != 0).then(|| part(8) | part(12) << 32)
}

functions! { FUNCTIONS, stdcall, pc:
    CreateFileA(path, access, share, _security, how, flags, _template) {
        let path = pc.ansi_text(path);
        pc.create_file(&path, access, share, how, flags)
    }
    CreateFileW(path, access, share, _security, how, flags, _template) {
        let path = pc.wide_text(path);
        pc.create_file(&path, access, share, how, flags)
    }
    ReadFile(handle, buffer, length, count, overlapped) {
        let from = offset(pc, overlapped);
        let can_read = |object: &&mut Object| matches!(object, Object::File(open) if open.read);
        let Some(Object::File(open)) = pc.threads.object(handle).filter(can_read) else {
            return pc.fail(error::INVALID_HANDLE, 0).into()
        };
        if let Some(from) = from {
            let _ = open.file.seek(SeekFrom::Start(from));
        }
        let buffer = pc.cpu.memory.slice_mut(buffer, length as usize);
        let mut done = 0;
        while let Ok(n @ 1..) = open.file.read(&mut buffer[done..]) {
            done += n;
        }
        if count != 0 {
            pc.cpu.memory.set(count, done as u32);
        }
        true
    }
    WriteFile(handle, buffer, length, count, overlapped) {
        let to = offset(pc, overlapped);
        let data = pc.cpu.memory.slice(buffer, length as usize);
        let result = match pc.threads.object(handle) {
            Some(Object::File(open)) if open.write => {
                if let Some(to) = to {
                    let _ = open.file.seek(SeekFrom::Start(to));
                }
                open.file.write_all(data).is_ok()
            },
            Some(Object::Console) => {
                let text = String::from_utf8_lossy(data).into_owned();
                pc.write_console(&text);
                true
            },
            _ => return pc.fail(error::INVALID_HANDLE, 0).into(),
        };
        if count != 0 {
            pc.cpu.memory.set(count, if result { length } else { 0 });
        }
        if result { 1 } else { pc.fail(error::DISK_FULL, 0) }
    }
    SetFilePointer(handle, low, high, from) {
        let by = if high == 0 { i64::from(low as i32) } else {
            (u64::from(low) | u64::from(pc.cpu.memory.u32(high)) << 32) as i64
        };
        match pc.seek(handle, by, from) {
            Ok(at) => {
                if high != 0 {
                    pc.cpu.memory.set(high, (at >> 32) as u32);
                }
                pc.set_last_error(0);
                at as u32
            },
            Err(error) => pc.fail(error, INVALID),
        }
    }
    SetFilePointerEx(handle, low, high, out, from) {
        match pc.seek(handle, (u64::from(low) | u64::from(high) << 32) as i64, from) {
            Ok(at) => {
                if out != 0 {
                    pc.cpu.memory.set(out, at);
                }
                1
            },
            Err(error) => pc.fail(error, 0),
        }
    }
    SetEndOfFile(handle) {
        match pc.threads.object(handle) {
            Some(Object::File(open)) if open.write => {
                let at = open.file.stream_position().unwrap_or(0);
                open.file.set_len(at).is_ok()
            },
            _ => pc.fail(error::INVALID_HANDLE, 0) != 0,
        }
    }
    FlushFileBuffers(handle) { matches!(pc.threads.object(handle), Some(Object::File(_))) }
    GetFileSize(handle, high) {
        match pc.file_size(handle) {
            Some(size) => {
                if high != 0 {
                    pc.cpu.memory.set(high, (size >> 32) as u32);
                }
                pc.set_last_error(0);
                size as u32
            },
            None => INVALID,
        }
    }
    GetFileSizeEx(handle, out) {
        let size = pc.file_size(handle);
        pc.cpu.memory.set(out, size.unwrap_or(0));
        size.is_some()
    }
    GetFileType(handle) {
        match pc.threads.object(handle) {
            Some(Object::File(_)) => 1,
            Some(Object::Console) => 2,
            _ => pc.fail(error::INVALID_HANDLE, 0),
        }
    }
    GetFileInformationByHandle(handle, out) {
        let found = match pc.threads.object(handle) {
            Some(Object::File(open)) => open.file.metadata().ok().map(Found::from),
            _ => None,
        };
        match found {
            Some(found) => {
                pc.write_attributes(out, &found);
                let memory = &mut pc.cpu.memory;
                // The number of the disk comes in between, and more after that
                let (high, low) = ((found.size >> 32) as u32, found.size as u32);
                for (at, value) in [(28, 0x1234_5678), (32, high), (36, low), (40, 1)] {
                    memory.set(out + at, value);
                }
                memory.set(out + 44, 0u64);
                1
            },
            None => pc.fail(error::INVALID_HANDLE, 0),
        }
    }
    GetFileTime(handle, created, used, changed) {
        let found = match pc.threads.object(handle) {
            Some(Object::File(open)) => open.file.metadata().ok().map(Found::from),
            _ => None,
        };
        for out in [created, used, changed] {
            if let (Some(found), 1..) = (found, out) {
                pc.cpu.memory.set(out, found.time);
            }
        }
        found.is_some()
    }
    SetFileTime(_handle, _created, _used, _changed) { true }
    LockFile(_handle, _low, _high, _count_low, _count_high) { true }
    UnlockFile(_handle, _low, _high, _count_low, _count_high) { true }
    GetFileAttributesA(path) {
        let path = pc.ansi_text(path);
        pc.attributes(&path)
    }
    GetFileAttributesW(path) {
        let path = pc.wide_text(path);
        pc.attributes(&path)
    }
    GetFileAttributesExA(path, _level, out) {
        let path = pc.ansi_text(path);
        pc.attributes_to(&path, out)
    }
    GetFileAttributesExW(path, _level, out) {
        let path = pc.wide_text(path);
        pc.attributes_to(&path, out)
    }
    SetFileAttributesA(path, _attributes) {
        let path = pc.ansi_text(path);
        let result = pc.look_up(&path).map(drop);
        pc.done(result)
    }
    SetFileAttributesW(path, _attributes) {
        let path = pc.wide_text(path);
        let result = pc.look_up(&path).map(drop);
        pc.done(result)
    }
    DeleteFileA(path) {
        let path = pc.ansi_text(path);
        let result = pc.delete_file(&path);
        pc.done(result)
    }
    DeleteFileW(path) {
        let path = pc.wide_text(path);
        let result = pc.delete_file(&path);
        pc.done(result)
    }
    MoveFileA(from, to) {
        let result = pc.move_file(&pc.ansi_text(from), &pc.ansi_text(to), false, false);
        pc.done(result)
    }
    MoveFileW(from, to) {
        let result = pc.move_file(&pc.wide_text(from), &pc.wide_text(to), false, false);
        pc.done(result)
    }
    MoveFileExA(from, to, flags) {
        let result = pc.move_file(&pc.ansi_text(from), &pc.ansi_text(to), flags & 1 != 0, false);
        pc.done(result)
    }
    MoveFileExW(from, to, flags) {
        let result = pc.move_file(&pc.wide_text(from), &pc.wide_text(to), flags & 1 != 0, false);
        pc.done(result)
    }
    CopyFileA(from, to, keep) {
        let result = pc.move_file(&pc.ansi_text(from), &pc.ansi_text(to), keep == 0, true);
        pc.done(result)
    }
    CopyFileW(from, to, keep) {
        let result = pc.move_file(&pc.wide_text(from), &pc.wide_text(to), keep == 0, true);
        pc.done(result)
    }
    CreateDirectoryA(path, _security) {
        let path = pc.ansi_text(path);
        let result = pc.create_folder(&path);
        pc.done(result)
    }
    CreateDirectoryW(path, _security) {
        let path = pc.wide_text(path);
        let result = pc.create_folder(&path);
        pc.done(result)
    }
    RemoveDirectoryA(path) {
        let path = pc.ansi_text(path);
        let result = pc.remove_folder(&path);
        pc.done(result)
    }
    RemoveDirectoryW(path) {
        let path = pc.wide_text(path);
        let result = pc.remove_folder(&path);
        pc.done(result)
    }
    GetCurrentDirectoryA(size, out) {
        let path = Files::text(&pc.files.current);
        pc.put_text_or_length(out, size, &path, false)
    }
    GetCurrentDirectoryW(size, out) {
        let path = Files::text(&pc.files.current);
        pc.put_text_or_length(out, size, &path, true)
    }
    SetCurrentDirectoryA(path) {
        let path = pc.ansi_text(path);
        let result = pc.change_folder(&path);
        pc.done(result)
    }
    SetCurrentDirectoryW(path) {
        let path = pc.wide_text(path);
        let result = pc.change_folder(&path);
        pc.done(result)
    }
    GetFullPathNameA(path, size, out, file) {
        let path = pc.ansi_text(path);
        pc.full_path(&path, size, out, file, false)
    }
    GetFullPathNameW(path, size, out, file) {
        let path = pc.wide_text(path);
        pc.full_path(&path, size, out, file, true)
    }
    GetLongPathNameW(path, out, size) {
        let path = pc.wide_text(path);
        pc.put_text_or_length(out, size, &path, true)
    }
    GetShortPathNameA(path, out, size) {
        let path = pc.ansi_text(path);
        pc.put_text_or_length(out, size, &path, false)
    }
    GetShortPathNameW(path, out, size) {
        let path = pc.wide_text(path);
        pc.put_text_or_length(out, size, &path, true)
    }
    GetTempPathA(size, out) { pc.put_text_or_length(out, size, &format!("{}\\", TEMP_FOLDER), false) }
    GetTempPathW(size, out) { pc.put_text_or_length(out, size, &format!("{}\\", TEMP_FOLDER), true) }
    GetTempFileNameA(folder, prefix, number, out) {
        match pc.temporary_file(&pc.ansi_text(folder), &pc.ansi_text(prefix), number) {
            Some((path, number)) => {
                pc.put_text(out, 260, &path, false);
                number
            },
            None => 0,
        }
    }
    GetTempFileNameW(folder, prefix, number, out) {
        match pc.temporary_file(&pc.wide_text(folder), &pc.wide_text(prefix), number) {
            Some((path, number)) => {
                pc.put_text(out, 260, &path, true);
                number
            },
            None => 0,
        }
    }
    GetWindowsDirectoryA(out, size) { pc.put_text_or_length(out, size, r"C:\Windows", false) }
    GetWindowsDirectoryW(out, size) { pc.put_text_or_length(out, size, r"C:\Windows", true) }
    GetSystemDirectoryA(out, size) { pc.put_text_or_length(out, size, SYSTEM_FOLDER, false) }
    GetSystemDirectoryW(out, size) { pc.put_text_or_length(out, size, SYSTEM_FOLDER, true) }
    FindFirstFileA(path, out) {
        let path = pc.ansi_text(path);
        pc.first_file(&path, out, false)
    }
    FindFirstFileW(path, out) {
        let path = pc.wide_text(path);
        pc.first_file(&path, out, true)
    }
    FindFirstFileExA(path, _level, out, _kind, _filter, _flags) {
        let path = pc.ansi_text(path);
        pc.first_file(&path, out, false)
    }
    FindFirstFileExW(path, _level, out, _kind, _filter, _flags) {
        let path = pc.wide_text(path);
        pc.first_file(&path, out, true)
    }
    FindNextFileA(handle, out) { pc.next_file(handle, out, false) }
    FindNextFileW(handle, out) { pc.next_file(handle, out, true) }
    FindClose(handle) {
        let known = matches!(pc.threads.object(handle), Some(Object::Search(_)));
        known && pc.threads.close(handle)
    }
    GetDriveTypeA(path) {
        let path = if path == 0 { "C:".into() } else { pc.ansi_text(path) };
        if path.to_lowercase().starts_with("c:") { 3 } else { 1 }
    }
    GetDriveTypeW(path) {
        let path = if path == 0 { "C:".into() } else { pc.wide_text(path) };
        if path.to_lowercase().starts_with("c:") { 3 } else { 1 }
    }
    GetLogicalDrives() { 4 }
    GetDiskFreeSpaceExA(_path, free, size, all_free) {
        for (out, value) in [(free, 100u64 << 30), (size, 400 << 30), (all_free, 100 << 30)] {
            if out != 0 {
                pc.cpu.memory.set(out, value);
            }
        }
        true
    }
    GetDiskFreeSpaceExW(_path, free, size, all_free) {
        for (out, value) in [(free, 100u64 << 30), (size, 400 << 30), (all_free, 100 << 30)] {
            if out != 0 {
                pc.cpu.memory.set(out, value);
            }
        }
        true
    }
    GetVolumeInformationA(_path, name, name_size, serial, longest, flags, system, system_size) {
        pc.put_text(name, name_size, "", false);
        pc.put_text(system, system_size, "NTFS", false);
        for (out, value) in [(serial, 0x1234_5678u32), (longest, 255), (flags, 0)] {
            if out != 0 {
                pc.cpu.memory.set(out, value);
            }
        }
        true
    }
    GetVolumeInformationW(_path, name, name_size, serial, longest, flags, system, system_size) {
        pc.put_text(name, name_size, "", true);
        pc.put_text(system, system_size, "NTFS", true);
        for (out, value) in [(serial, 0x1234_5678u32), (longest, 255), (flags, 0)] {
            if out != 0 {
                pc.cpu.memory.set(out, value);
            }
        }
        true
    }
    AreFileApisANSI() { true }
    PeekNamedPipe(_pipe, _buffer, _size, _read, _there, _left) { pc.fail(error::INVALID_HANDLE, 0) }

    CreateFileMappingA(handle, _security, _protection, _high, low, _name) {
        let data = match pc.threads.object(handle) {
            Some(Object::File(open)) => {
                let mut data = Vec::new();
                let before = open.file.stream_position().unwrap_or(0);
                let _ = open.file.seek(SeekFrom::Start(0)).and_then(|_| open.file.read_to_end(&mut data));
                let _ = open.file.seek(SeekFrom::Start(before));
                data
            },
            _ => vec![0; low.min(0x1000_0000) as usize],
        };
        if data.is_empty() { 0 } else { pc.threads.add_object(Object::Mapping(data)) }
    }
    CreateFileMappingW(handle, _security, _protection, _high, low, _name) {
        let data = match pc.threads.object(handle) {
            Some(Object::File(open)) => {
                let mut data = Vec::new();
                let before = open.file.stream_position().unwrap_or(0);
                let _ = open.file.seek(SeekFrom::Start(0)).and_then(|_| open.file.read_to_end(&mut data));
                let _ = open.file.seek(SeekFrom::Start(before));
                data
            },
            _ => vec![0; low.min(0x1000_0000) as usize],
        };
        if data.is_empty() { 0 } else { pc.threads.add_object(Object::Mapping(data)) }
    }
    MapViewOfFile(handle, _access, _high, from, length) {
        let data = match pc.threads.object(handle) {
            Some(Object::Mapping(data)) => data.get(from as usize..).unwrap_or_default().to_vec(),
            _ => return pc.fail(error::INVALID_HANDLE, 0).into(),
        };
        let length = if length == 0 { data.len() } else { data.len().min(length as usize) };
        let address = pc.pages(length as u32);
        if address != 0 {
            pc.cpu.memory.write(address, &data[..length]);
        }
        address
    }
    UnmapViewOfFile(address) { pc.free_pages(address) }

    GetStdHandle(which) { pc.standard_handle(which) }
    SetStdHandle(which, handle) {
        let place = pc.files.standard.get_mut((-10i32).wrapping_sub(which as i32) as usize);
        let known = place.is_some();
        if let Some(place) = place {
            *place = Some(handle);
        }
        known
    }
    SetHandleCount(count) { count }
    GetConsoleCP() { 932 }
    GetConsoleOutputCP() { 932 }
    GetConsoleMode(_handle, _out) { false }
    SetConsoleMode(_handle, _mode) { false }
    GetConsoleWindow() { 0 }
    AllocConsole() { false }
    FreeConsole() { false }
    AttachConsole(_process) { false }
    SetConsoleCtrlHandler(_function, _add) { true }
    SetConsoleTitleA(_title) { false }
    ReadConsoleW(_handle, _buffer, _count, _read, _control) { false }
    WriteConsoleA(_handle, text, count, written, _reserved) {
        let text = String::from_utf8_lossy(pc.cpu.memory.slice(text, count as usize)).into_owned();
        pc.write_console(&text);
        if written != 0 {
            pc.cpu.memory.set(written, count);
        }
        true
    }
    WriteConsoleW(_handle, text, count, written, _reserved) {
        let letters: Vec<u16> = (0..count).map(|n| pc.cpu.memory.u16(text + 2 * n)).collect();
        pc.write_console(&String::from_utf16_lossy(&letters));
        if written != 0 {
            pc.cpu.memory.set(written, count);
        }
        true
    }
}

/// The folders that SHGetFolderPath and its relatives know, by their numbers
pub(super) fn known_folder(number: u32) -> Option<&'static str> {
    Some(match number & 0xff {
        // The desktop, its files, and what's saved in the home folder
        0 | 0x10 => r"C:\Users\Player\Desktop",
        5 => r"C:\Users\Player\Documents",
        0x0d => r"C:\Users\Player\Music",
        0x0e => r"C:\Users\Player\Videos",
        0x27 => r"C:\Users\Player\Pictures",
        0x14 => r"C:\Windows\Fonts",
        0x1a => ROAMING_FOLDER,
        0x1c => super::LOCAL_FOLDER,
        0x23 => r"C:\ProgramData",
        0x24 => r"C:\Windows",
        0x25 | 0x29 => SYSTEM_FOLDER,
        0x26 | 0x2a => r"C:\Program Files",
        0x28 => r"C:\Users\Player",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths() {
        let files = Files::new(super::super::game_folders("somewhere".into(), "elsewhere".into()));
        let resolve = |path| files.resolve(path).map(|parts| Files::text(&parts));
        assert_eq!(resolve("data.win").as_deref(), Some(r"C:\game\data.win"));
        assert_eq!(resolve(r"sub/..\.\\a. ").as_deref(), Some(r"C:\game\a"));
        assert_eq!(resolve(r"..\..\..\x").as_deref(), Some(r"C:\x"));
        assert_eq!(resolve(r"\\?\c:\Users").as_deref(), Some(r"C:\Users"));
        assert_eq!(resolve(r"D:\x"), None);
        assert_eq!(resolve(r"\\server\x"), None);
    }

    #[test]
    fn nothing_is_outside() {
        let mut files = Files::new(super::super::game_folders("somewhere".into(), "elsewhere".into()));
        let mut real = |path| {
            let parts = files.resolve(path)?;
            files.real(&parts)
        };
        assert_eq!(real(r"C:\GAME\a\b"), Some(["somewhere", "a", "b"].iter().collect()));
        let saves = ["somewhere", "AppData", "Local", "x"].iter().collect();
        assert_eq!(real(r"C:\Users\Player\AppData\Local\x"), Some(saves));
        assert_eq!(real(r"C:\Users\Player\AppData\Local\Temp\x"), Some(["elsewhere", "x"].iter().collect()));
        for path in [r"..\x", r"C:\game2", "a:b", "NUL", "com1.txt", r"C:\Windows\system32\x.dll", "a\0b"] {
            assert_eq!(real(path), None, "{}", path);
        }
    }

    #[test]
    fn patterns() {
        let fits = |name: &str, pattern: &str| {
            fits(&name.chars().collect::<Vec<_>>(), &pattern.chars().collect::<Vec<_>>())
        };
        assert!(fits("SAVE1.DAT", "SAVE?.DAT") && fits("SAVE1", "SAVE??") && fits("A.B.C", "*.C") && fits("", "*"));
        assert!(!fits("SAVE12.DAT", "SAVE?.DAT") && !fits("A.TXT", "*.C"));
    }
}
