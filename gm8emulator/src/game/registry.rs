//! A stand-in for the Windows registry, for GM8's registry functions (local change, not upstream).
//!
//! Games use the registry to keep settings, saves and things shared between several executables of one game (such
//! as a key configuration program and the game itself). Like the real registry it's shared by all games, but it's
//! kept in a file of its own, which the front end chooses with `set_file`: the real registry is never touched.
//! Without a file, values only last until the program ends.
//!
//! Key paths and value names are compared without case, like in Windows. A value read with the wrong type reads as
//! "" or 0, like a value that doesn't exist.

use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicI32, Ordering},
        Mutex,
    },
};

#[derive(Clone)]
enum Entry {
    Str(Vec<u8>),
    Real(f64),
}

/// Values by (root, key, name). Key and name are lowercased; the original spelling is kept for the file.
struct Registry {
    file: Option<PathBuf>,
    loaded: bool,
    values: BTreeMap<(i32, Vec<u8>, Vec<u8>), (Vec<u8>, Vec<u8>, Entry)>,
    at_start: Option<Vec<u8>>,
}

static REGISTRY: Mutex<Registry> =
    Mutex::new(Registry { file: None, loaded: false, values: BTreeMap::new(), at_start: None });

/// The root that registry_set_root chose for the `_ext` functions: 0 HKEY_CURRENT_USER, 1 HKEY_LOCAL_MACHINE,
/// 2 HKEY_CLASSES_ROOT, 3 HKEY_USERS
static ROOT: AtomicI32 = AtomicI32::new(0);

/// Chooses the file that keeps the registry. Call before the game is launched (its first room can already use it).
pub fn set_file(path: PathBuf) {
    if let Ok(mut registry) = REGISTRY.lock() {
        registry.file = Some(path);
        registry.loaded = false;
        registry.values.clear();
    }
    ROOT.store(0, Ordering::Relaxed);
}

/// What the registry's file had in it when the game first used the registry, for bug reports (see report.rs)
pub fn at_start() -> Option<Vec<u8>> {
    REGISTRY.lock().ok()?.at_start.clone()
}

pub fn set_root(root: i32) {
    ROOT.store(root, Ordering::Relaxed);
}

/// The key GM8 gives each game for the functions without `_ext`, in HKEY_CURRENT_USER
pub fn game_key(game_id: i32) -> Vec<u8> {
    format!("Software\\GameMaker\\GM{}", game_id).into_bytes()
}

/// `root` is None for the functions without `_ext`, which always use HKEY_CURRENT_USER.
fn index(root: Option<i32>, key: &[u8], name: &[u8]) -> (i32, Vec<u8>, Vec<u8>) {
    let root = root.unwrap_or(0);
    (root, normalise_key(key).to_ascii_lowercase(), name.to_ascii_lowercase())
}

/// Leading and trailing backslashes don't matter, and nor do doubled ones
fn normalise_key(key: &[u8]) -> Vec<u8> {
    key.split(|&b| b == b'\\').filter(|part| !part.is_empty()).collect::<Vec<_>>().join(&b'\\')
}

pub fn ext_root() -> Option<i32> {
    Some(ROOT.load(Ordering::Relaxed))
}

pub fn write_string(root: Option<i32>, key: &[u8], name: &[u8], value: &[u8]) {
    write(root, key, name, Entry::Str(value.to_vec()));
}

pub fn write_real(root: Option<i32>, key: &[u8], name: &[u8], value: f64) {
    write(root, key, name, Entry::Real(value));
}

pub fn read_string(root: Option<i32>, key: &[u8], name: &[u8]) -> Vec<u8> {
    match read(root, key, name) {
        Some(Entry::Str(s)) => s,
        _ => Vec::new(),
    }
}

pub fn read_real(root: Option<i32>, key: &[u8], name: &[u8]) -> f64 {
    match read(root, key, name) {
        Some(Entry::Real(x)) => x,
        _ => 0.0,
    }
}

pub fn exists(root: Option<i32>, key: &[u8], name: &[u8]) -> bool {
    read(root, key, name).is_some()
}

fn read(root: Option<i32>, key: &[u8], name: &[u8]) -> Option<Entry> {
    let mut registry = REGISTRY.lock().ok()?;
    registry.load();
    registry.values.get(&index(root, key, name)).map(|(_, _, entry)| entry.clone())
}

fn write(root: Option<i32>, key: &[u8], name: &[u8], entry: Entry) {
    if let Ok(mut registry) = REGISTRY.lock() {
        registry.load();
        registry.values.insert(index(root, key, name), (normalise_key(key), name.to_vec(), entry));
        registry.save();
    }
}

// The file has one value per line: root, key, name, type ("s" or "r") and value, separated by tabs. Strings are
// stored as the game gave them (they're bytes in the game's own encoding), with \, tab and line breaks escaped.

impl Registry {
    fn load(&mut self) {
        if self.loaded {
            return
        }
        self.loaded = true;
        let Some(data) = self.file.as_ref().and_then(|f| std::fs::read(f).ok()) else { return };
        self.at_start = Some(data.clone());
        for line in data.split(|&b| b == b'\n') {
            let fields = line.split(|&b| b == b'\t').map(unescape).collect::<Vec<_>>();
            let [root, key, name, kind, value] = fields.as_slice() else { continue };
            let Some(root) = std::str::from_utf8(root).ok().and_then(|r| r.parse::<i32>().ok()) else { continue };
            let entry = match kind.as_slice() {
                b"s" => Entry::Str(value.clone()),
                b"r" => match std::str::from_utf8(value).ok().and_then(|v| v.parse::<f64>().ok()) {
                    Some(x) => Entry::Real(x),
                    None => continue,
                },
                _ => continue,
            };
            self.values.insert(index(Some(root), key, name), (key.clone(), name.clone(), entry));
        }
    }

    fn save(&self) {
        let Some(file) = &self.file else { return };
        let mut data = Vec::new();
        for ((root, _, _), (key, name, entry)) in &self.values {
            data.extend_from_slice(root.to_string().as_bytes());
            data.push(b'\t');
            data.extend(escape(key));
            data.push(b'\t');
            data.extend(escape(name));
            match entry {
                Entry::Str(s) => {
                    data.extend_from_slice(b"\ts\t");
                    data.extend(escape(s));
                },
                Entry::Real(x) => {
                    data.extend_from_slice(b"\tr\t");
                    data.extend_from_slice(x.to_string().as_bytes());
                },
            }
            data.push(b'\n');
        }
        // Write a new file and then replace the old one, so a crash can't leave half a file
        let temp = file.with_extension("tmp");
        if std::fs::write(&temp, &data).and_then(|_| std::fs::rename(&temp, file)).is_err() {
            eprintln!("WARNING: couldn't save the registry to {}", file.display());
        }
    }
}

fn escape(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    for &b in bytes {
        match b {
            b'\\' => out.extend_from_slice(b"\\\\"),
            b'\t' => out.extend_from_slice(b"\\t"),
            b'\n' => out.extend_from_slice(b"\\n"),
            b'\r' => out.extend_from_slice(b"\\r"),
            b => out.push(b),
        }
    }
    out
}

fn unescape(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut iter = bytes.iter();
    while let Some(&b) = iter.next() {
        if b == b'\\' {
            match iter.next() {
                Some(b't') => out.push(b'\t'),
                Some(b'n') => out.push(b'\n'),
                Some(b'r') => out.push(b'\r'),
                Some(&other) => out.push(other),
                None => out.push(b'\\'),
            }
        } else if b != b'\r' {
            out.push(b);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escaping_round_trips() {
        let original = b"a\\b\tc\nd\re\x82\xa0".to_vec();
        assert_eq!(unescape(&escape(&original)), original);
    }

    #[test]
    fn keys_ignore_case_and_extra_backslashes() {
        assert_eq!(index(Some(0), b"\\Software\\\\Foo\\", b"Name"), index(Some(0), b"software\\foo", b"name"));
    }
}
