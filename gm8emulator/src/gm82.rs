//! GameMaker 8.2 (local change for the IWannaOpen port, not upstream): native stand-ins for the DLLs of its extensions.
//!
//! GameMaker 8.2 is GameMaker 8.1 with patches and a set of extensions (github.com/GM82Project). Half of an extension
//! is GML, which is inside each game's exe in the version the game was made with and runs as it is. The other half is
//! a DLL. Most of these DLLs reach into the memory of the original runner or call Windows and Direct3D for it, so they
//! can't work with this runner, on Windows either: these stand-ins are always used, never the DLLs.
//!
//! What each module is based on, and under which licence, is said at its top (and in IWannaOpen's docs/licences.md).

pub mod buffers;
pub mod core;
pub mod dialogs;
pub mod dx;
pub mod gltf;
pub mod menus;
pub mod net;
pub mod physics;
pub mod windows;

use crate::{
    game::{external::dll_file_name, Game},
    gml::{Function, Value},
};
use gm8exe::asset::extension::Extension;
use std::collections::HashMap;

/// What the DLLs keep between calls
#[derive(Default)]
pub struct State {
    /// What clipboard_set_text put there
    pub clipboard: Option<crate::gml::String>,
    pub core: core::State,
    pub buffers: buffers::State,
    pub net: net::State,
    pub dx: dx::State,
    pub gltf: gltf::State,
    pub physics: physics::State,
    pub menus: menus::State,
    pub dialogs: dialogs::State,
}

/// Which versions of the extensions a game has, for what changed between them
#[derive(Clone, Copy, Default)]
pub struct Versions {
    pub core: core::Version,
    /// Whether it draws with one of the Direct3D extensions
    pub direct3d: bool,
}

impl Versions {
    /// Extensions don't say which version they are, but the functions they have do
    pub fn of(extensions: &[Extension]) -> Self {
        let functions = |dll: &str| {
            extensions
                .iter()
                .flat_map(|extension| extension.files.iter())
                .filter(|file| file.name.0.eq_ignore_ascii_case(dll.as_bytes()))
                .flat_map(|file| file.functions.iter())
                .flat_map(|function| [function.name.0.to_vec(), function.external_name.0.to_vec()])
                .collect::<Vec<_>>()
        };
        let direct3d = ["gm82dx8.dll", "gm82dx9.dll"].iter().any(|dll| !functions(dll).is_empty());
        Self { core: core::Version::of(&functions("gm82core.dll")), direct3d }
    }
}

/// The stand-in for a function of one of GameMaker 8.2's DLLs
pub fn lookup(dll: &str, sym: &str, versions: &Versions) -> Option<Function> {
    match dll_file_name(dll).to_ascii_lowercase().as_str() {
        "gm82core.dll" => core::lookup(sym, versions.core),
        "gm82buf.dll" | "gm82net.dll" => buffers::lookup(sym).or_else(|| net::lookup(sym)),
        "gm82dx8.dll" => dx::lookup::<false>(sym),
        "gm82dx9.dll" => dx::lookup::<true>(sym),
        "gm82gltf.dll" => gltf::lookup(sym),
        "extremephysics.dll" => physics::lookup(sym),
        "n_menu.dll" => menus::lookup(sym),
        "windows_dialogs.dll" => dialogs::lookup(sym),
        "gm82joy.dll" | "gm82drag.dll" | "gm82live.dll" | "gm82alpha.dll" | "d3dx9_43.dll" | "fmodex.dll" => {
            windows::lookup(sym)
        },
        _ => None,
    }
}

/// A function that only calculates: `reals!(|x, y| x + y)`. The DLLs' functions take and give 64-bit numbers.
macro_rules! reals {
    (|| $body:expr) => {
        crate::gml::Function::Pure(|_| Ok(crate::gml::Value::from($body)))
    };
    (|$($arg:ident),*| $body:expr) => {
        crate::gml::Function::Pure(|args| {
            let mut given = args.iter().map($crate::gm82::real_value);
            $(let $arg: f64 = given.next().unwrap_or(0.0);)*
            Ok(crate::gml::Value::from($body))
        })
    };
}
use reals;

fn real_value(value: &Value) -> f64 {
    match value {
        Value::Real(x) => (*x).into(),
        Value::Str(_) => 0.0,
    }
}

/// A number a DLL gets
fn real(args: &[Value], i: usize) -> f64 {
    args.get(i).map_or(0.0, real_value)
}

/// A string as a DLL gets it: up to its first zero byte
fn text(args: &[Value], i: usize) -> &[u8] {
    match args.get(i) {
        Some(Value::Str(s)) => {
            let bytes = s.as_ref();
            &bytes[..bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len())]
        },
        _ => &[],
    }
}

/// A file name a DLL gets
fn path(game: &Game, args: &[Value], i: usize) -> String {
    crate::gml::file::to_path(&game.decode_str(text(args, i))).into_owned()
}

/// What `(int)x` is in C on x86: towards zero, and the lowest number for what doesn't fit
fn int(x: f64) -> i32 {
    if x > -2147483649.0 && x < 2147483648.0 { x as i32 } else { i32::MIN }
}

/// What `(unsigned int)x` is: only the lowest 32 bits stay
fn uint(x: f64) -> u32 {
    x as i64 as u32
}

/// C's `min` and `max` macros, which treat NaN their own way
fn min(a: f64, b: f64) -> f64 {
    if a < b { a } else { b }
}
fn max(a: f64, b: f64) -> f64 {
    if a > b { a } else { b }
}

/// Things with a number, which count from 1 for each kind
struct Table<T> {
    all: HashMap<u32, T>,
    last: u32,
}

impl<T> Default for Table<T> {
    fn default() -> Self {
        Self { all: HashMap::new(), last: 0 }
    }
}

impl<T> Table<T> {
    fn add(&mut self, thing: T) -> u32 {
        self.last += 1;
        self.all.insert(self.last, thing);
        self.last
    }

    fn get(&self, id: f64) -> Option<&T> {
        self.all.get(&(id as u32))
    }

    fn get_mut(&mut self, id: f64) -> Option<&mut T> {
        self.all.get_mut(&(id as u32))
    }

    fn remove(&mut self, id: f64) -> Option<T> {
        self.all.remove(&(id as u32))
    }
}

/// Where `needle` first is in `haystack`, which isn't for an empty one
fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() { None } else { haystack.windows(needle.len()).position(|window| window == needle) }
}
