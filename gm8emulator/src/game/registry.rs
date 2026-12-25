//! A stand-in for the Windows registry, for GM8's registry functions (local change, not upstream).
//!
//! Games use the registry to keep settings, saves and things shared between several executables of one game (such
//! as a key configuration program and the game itself). Like the real registry it's shared by all games, but it's
//! kept in a file of its own, which the front end chooses with `set_file`: the real registry is never touched.
//! Without a file, values only last until the program ends.
//!
//! The file also says which keys each game has used (`set_game`), so that a front end can tell which values belong
//! with a game's saves, and a bug report only has the ones the game could see.
//!
//! Key paths and value names are compared without case, like in Windows. A value read with the wrong type reads as
//! "" or 0, like a value that doesn't exist.

use std::{
    collections::{BTreeMap, BTreeSet},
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
type Values = BTreeMap<(i32, Vec<u8>, Vec<u8>), (Vec<u8>, Vec<u8>, Entry)>;

struct Registry {
    file: Option<PathBuf>,
    /// What the file calls the game that's being played, if it's to say which keys it has used
    game: Vec<u8>,
    loaded: bool,
    values: Values,
    /// The keys (lowercased) that games have used, with each game
    used: BTreeSet<(i32, Vec<u8>, Vec<u8>)>,
    /// The values when the game first used the registry, and the keys it has used since then
    at_start: Values,
    used_now: BTreeSet<(i32, Vec<u8>)>,
}

static REGISTRY: Mutex<Registry> = Mutex::new(Registry {
    file: None,
    game: Vec::new(),
    loaded: false,
    values: BTreeMap::new(),
    used: BTreeSet::new(),
    at_start: BTreeMap::new(),
    used_now: BTreeSet::new(),
});

/// The root that registry_set_root chose for the `_ext` functions: 0 HKEY_CURRENT_USER, 1 HKEY_LOCAL_MACHINE,
/// 2 HKEY_CLASSES_ROOT, 3 HKEY_USERS
static ROOT: AtomicI32 = AtomicI32::new(0);

/// Chooses the file that keeps the registry. Call before the game is launched (its first room can already use it).
pub fn set_file(path: PathBuf) {
    if let Ok(mut registry) = REGISTRY.lock() {
        registry.file = Some(path);
        registry.loaded = false;
        registry.values.clear();
        registry.used.clear();
        registry.at_start.clear();
        registry.used_now.clear();
    }
    ROOT.store(0, Ordering::Relaxed);
}

/// Has the file say which keys the game uses, under this name. Call before the game is launched.
pub fn set_game(name: &str) {
    if let Ok(mut registry) = REGISTRY.lock() {
        registry.game = name.into();
    }
}

/// What there was under the keys the game has used, when it first used the registry, for bug reports (see report.rs):
/// the lines of a file for `set_file`. None if the game hasn't used it. Other games' values aren't in there.
pub fn at_start() -> Option<Vec<u8>> {
    let registry = REGISTRY.lock().ok()?;
    if registry.used_now.is_empty() {
        return None
    }
    let used = &registry.used_now;
    Some(lines(registry.at_start.iter().filter(|((root, key, _), _)| used.contains(&(*root, key.clone())))))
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
    let index = index(root, key, name);
    if registry.note_use(&index) {
        registry.save();
    }
    registry.values.get(&index).map(|(_, _, entry)| entry.clone())
}

fn write(root: Option<i32>, key: &[u8], name: &[u8], entry: Entry) {
    if let Ok(mut registry) = REGISTRY.lock() {
        registry.load();
        let index = index(root, key, name);
        registry.note_use(&index);
        registry.values.insert(index, (normalise_key(key), name.to_vec(), entry));
        registry.save();
    }
}

// The file has one value per line: root, key, name, type ("s" or "r") and value, separated by tabs. Strings are
// stored as the game gave them (they're bytes in the game's own encoding), with \, tab and line breaks escaped.
// Then there's a line for each key that a game has used: "used", root, key and the game. (Versions of this that don't
// know those leave them out, like any line without five fields.)

impl Registry {
    /// The game uses the key of this value. Returns whether the file doesn't say so yet.
    fn note_use(&mut self, (root, key, _): &(i32, Vec<u8>, Vec<u8>)) -> bool {
        self.used_now.insert((*root, key.clone()))
            && !self.game.is_empty()
            && self.used.insert((*root, key.clone(), self.game.clone()))
    }

    fn load(&mut self) {
        if self.loaded {
            return
        }
        self.loaded = true;
        let Some(data) = self.file.as_ref().and_then(|f| std::fs::read(f).ok()) else { return };
        self.parse(&data);
        self.at_start = self.values.clone();
    }

    fn parse(&mut self, data: &[u8]) {
        for line in data.split(|&b| b == b'\n') {
            let fields = line.split(|&b| b == b'\t').map(unescape).collect::<Vec<_>>();
            let number = |field: &[u8]| std::str::from_utf8(field).ok().and_then(|r| r.parse::<i32>().ok());
            if let [used, root, key, game] = fields.as_slice() {
                if let (b"used", Some(root)) = (used.as_slice(), number(root)) {
                    self.used.insert((root, normalise_key(key).to_ascii_lowercase(), game.clone()));
                }
                continue
            }
            let [root, key, name, kind, value] = fields.as_slice() else { continue };
            let Some(root) = number(root) else { continue };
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

    fn to_file(&self) -> Vec<u8> {
        let mut data = lines(&self.values);
        for (root, key, game) in &self.used {
            data.extend_from_slice(format!("used\t{}\t", root).as_bytes());
            data.extend(escape(key));
            data.push(b'\t');
            data.extend(escape(game));
            data.push(b'\n');
        }
        data
    }

    fn save(&self) {
        let Some(file) = &self.file else { return };
        let data = self.to_file();
        // Write a new file and then replace the old one, so a crash can't leave half a file
        let temp = file.with_extension("tmp");
        if std::fs::write(&temp, &data).and_then(|_| std::fs::rename(&temp, file)).is_err() {
            eprintln!("WARNING: couldn't save the registry to {}", file.display());
        }
    }
}

/// The file's lines for these values
fn lines<'a>(values: impl IntoIterator<Item = (&'a (i32, Vec<u8>, Vec<u8>), &'a (Vec<u8>, Vec<u8>, Entry))>) -> Vec<u8> {
    let mut data = Vec::new();
    for ((root, _, _), (key, name, entry)) in values {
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
    data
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

    #[test]
    fn the_file_says_which_game_uses_which_key() {
        let new = |game: &str| Registry {
            file: None,
            game: game.into(),
            loaded: true,
            values: BTreeMap::new(),
            used: BTreeSet::new(),
            at_start: BTreeMap::new(),
            used_now: BTreeSet::new(),
        };
        // As older versions wrote it
        let old = b"0\tSoftware\\\\GameMaker\\\\GM12\tBest\tr\t3.5\n0\tSoftware\\\\Other\tName\ts\t\x82\xa0\\t1\n";
        let mut registry = new("My game");
        registry.parse(old);
        assert_eq!((registry.values.len(), registry.used.len()), (2, 0));
        assert_eq!(registry.to_file(), old);

        assert!(registry.note_use(&index(None, &game_key(12), b"best")));
        // Only the first use of a key is news
        assert!(!registry.note_use(&index(None, &game_key(12), b"something else")));
        let written = registry.to_file();
        assert_eq!(&written[old.len()..], b"used\t0\tsoftware\\\\gamemaker\\\\gm12\tMy game\n");

        // Another game adds itself, and what the file said stays
        let mut registry = new("Another");
        registry.parse(&written);
        assert!(registry.note_use(&index(Some(0), b"software\\gamemaker\\gm12", b"")));
        assert_eq!((registry.values.len(), registry.used.len()), (2, 2));
        // Without a name, nothing is said about the game
        let mut registry = new("");
        registry.parse(&written);
        assert!(!registry.note_use(&index(Some(0), b"Software\\Other", b"Name")));
        assert_eq!(registry.to_file(), written);
    }
}
