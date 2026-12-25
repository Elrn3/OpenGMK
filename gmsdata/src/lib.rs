//! Reads the data file ("data.win") of games made with GameMaker: Studio 1.4 (bytecode versions 15 and 16).
//!
//! The file is an IFF-style container: "FORM" and its length, then chunks that each start with a four-letter name
//! and a 32-bit length. Assets refer to each other by absolute file offsets ("pointers"), lists are a count followed
//! by that many pointers, and strings are referred to by the offset of their characters, which are preceded by their
//! length. Games built as a single exe keep the same data inside the exe (see [`find_in_exe`]).
//!
//! This reader was written from the file layout alone; it contains no code from other projects.

pub mod bytecode;
mod read;

use read::{put_u32, string_at, u32_at, Reader};
use std::{collections::HashMap, fmt, ops::Range};

/// What went wrong reading a data file
#[derive(Debug, Clone)]
pub struct Error(pub String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

macro_rules! bail {
    ($($arg:tt)*) => { return Err(Error(format!($($arg)*))) };
}

/// The game's data, as read from its data file
pub struct GmsData {
    raw: Box<[u8]>,
    pub chunks: Vec<Chunk>,
    /// Whether the game was built with YYC, which compiles the code into the exe: then there's no bytecode, and
    /// [`code`](Self::code), [`variables`](Self::variables) and [`functions`](Self::functions) are empty
    pub yyc: bool,
    pub general: General,
    pub sounds: Vec<Option<Sound>>,
    pub audio_groups: Vec<String>,
    pub sprites: Vec<Option<Sprite>>,
    pub backgrounds: Vec<Option<Background>>,
    pub paths: Vec<Option<Path>>,
    pub scripts: Vec<Option<Script>>,
    /// Code to run once when the game starts, before the first room
    pub global_scripts: Vec<i32>,
    pub fonts: Vec<Option<Font>>,
    pub shaders: Vec<Option<Shader>>,
    pub timelines: Vec<Option<Timeline>>,
    pub objects: Vec<Option<Object>>,
    pub rooms: Vec<Option<Room>>,
    pub texture_items: Vec<TextureItem>,
    pub code: Vec<Code>,
    pub variables: Vec<Variable>,
    /// How many variables are of each kind (from the variable chunk's header)
    pub variable_counts: [u32; 3],
    pub functions: Vec<Function>,
    pub code_locals: Vec<CodeLocals>,
    /// The string table, which `push.s` refers to by index
    pub strings: Vec<Box<[u8]>>,
    textures: Vec<Range<usize>>,
    audio: Vec<Range<usize>>,
}

/// A chunk of the data file
#[derive(Debug, Clone)]
pub struct Chunk {
    pub name: [u8; 4],
    pub range: Range<usize>,
}

/// The game's general information (chunk GEN8)
#[derive(Debug, Clone)]
pub struct General {
    pub disable_debugger: bool,
    pub bytecode_version: u8,
    pub file_name: String,
    pub config: String,
    pub last_object: u32,
    pub last_tile: u32,
    pub game_id: u32,
    pub name: String,
    /// Major, minor, release and build numbers. GameMaker: Studio 1.4 writes 1.0.0 and its own build number.
    pub version: [u32; 4],
    pub window_width: u32,
    pub window_height: u32,
    /// Flags: see [`info`]
    pub info: u32,
    pub display_name: String,
    pub steam_app_id: i32,
    pub room_order: Vec<i32>,
}

/// Flags in [`General::info`]
pub mod info {
    pub const FULLSCREEN: u32 = 0x0001;
    pub const INTERPOLATE: u32 = 0x0008;
    pub const KEEP_ASPECT: u32 = 0x0010;
    pub const SHOW_CURSOR: u32 = 0x0020;
    pub const SIZEABLE: u32 = 0x0040;
    pub const SCREEN_KEY: u32 = 0x0080;
}

#[derive(Debug, Clone)]
pub struct Sound {
    pub name: String,
    pub flags: u32,
    /// The file type, such as ".wav" or ".ogg"
    pub kind: String,
    pub file: String,
    pub effects: u32,
    pub volume: f32,
    pub pitch: f32,
    pub group: i32,
    /// Index into the embedded audio, or -1 if the sound is a separate file in the game's folder
    pub audio: i32,
}

/// Flags in [`Sound::flags`]
pub mod sound_flags {
    pub const EMBEDDED: u32 = 0x1;
    pub const COMPRESSED: u32 = 0x2;
}

#[derive(Debug, Clone)]
pub struct Sprite {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub bbox_left: i32,
    pub bbox_right: i32,
    pub bbox_bottom: i32,
    pub bbox_top: i32,
    pub transparent: bool,
    pub smooth: bool,
    pub preload: bool,
    pub bbox_mode: u32,
    /// 0: rectangle, 1: precise, 2: rotated rectangle
    pub collision_kind: u32,
    pub origin_x: i32,
    pub origin_y: i32,
    /// Texture items, as indices into [`GmsData::texture_items`]
    pub frames: Vec<Option<usize>>,
    /// Collision masks: one bit per pixel, most significant bit first, each row padded to a whole byte. There's one
    /// per frame, or a single one for all frames.
    pub masks: Vec<Box<[u8]>>,
}

/// Where an image (a sprite frame, a background, a font's glyphs) is on a texture page
#[derive(Debug, Clone, Copy)]
pub struct TextureItem {
    pub source_x: u16,
    pub source_y: u16,
    pub source_w: u16,
    pub source_h: u16,
    /// Where the part on the page goes in the image, which may have been trimmed of transparent edges
    pub target_x: u16,
    pub target_y: u16,
    pub target_w: u16,
    pub target_h: u16,
    /// The size of the whole image
    pub bound_w: u16,
    pub bound_h: u16,
    pub page: u16,
}

#[derive(Debug, Clone)]
pub struct Background {
    pub name: String,
    pub transparent: bool,
    pub smooth: bool,
    pub preload: bool,
    pub texture: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct Path {
    pub name: String,
    pub smooth: bool,
    pub closed: bool,
    pub precision: u32,
    pub points: Vec<PathPoint>,
}

#[derive(Debug, Clone, Copy)]
pub struct PathPoint {
    pub x: f32,
    pub y: f32,
    pub speed: f32,
}

/// A shader (chunk SHDR). Only the GLSL ES sources are kept, which are what a runner using OpenGL needs; the chunk
/// also has GLSL 1.20 and HLSL versions.
#[derive(Debug, Clone)]
pub struct Shader {
    pub name: String,
    /// The GLSL ES 1.00 vertex shader, with GameMaker: Studio's own declarations (gm_Matrices and so on) at the top
    pub vertex: String,
    /// The GLSL ES 1.00 fragment shader, with GameMaker: Studio's own declarations at the top
    pub fragment: String,
    /// The vertex attributes the shader takes (in_Position and so on)
    pub attributes: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Script {
    pub name: String,
    pub code: i32,
}

#[derive(Debug, Clone)]
pub struct Font {
    pub name: String,
    pub display_name: String,
    pub size: u32,
    pub bold: bool,
    pub italic: bool,
    pub range_start: u16,
    pub charset: u8,
    pub antialias: u8,
    pub range_end: u32,
    pub texture: Option<usize>,
    pub scale_x: f32,
    pub scale_y: f32,
    pub glyphs: Vec<Glyph>,
}

/// A character of a font: where it is in the font's texture item, how far to move on after it (`shift`) and how
/// far it's drawn from where it starts (`offset`)
#[derive(Debug, Clone, Copy)]
pub struct Glyph {
    pub character: u16,
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
    pub shift: i16,
    pub offset: i16,
}

#[derive(Debug, Clone)]
pub struct Timeline {
    pub name: String,
    pub moments: Vec<(u32, Vec<Action>)>,
}

#[derive(Debug, Clone)]
pub struct Object {
    pub name: String,
    pub sprite: i32,
    pub visible: bool,
    pub solid: bool,
    pub depth: i32,
    pub persistent: bool,
    /// The parent object, or a negative number for none
    pub parent: i32,
    pub mask: i32,
    pub uses_physics: bool,
    /// The object's events, by event type (create, destroy, alarm, step, collision, keyboard, mouse, other, draw,
    /// key press, key release, trigger)
    pub events: Vec<Vec<Event>>,
}

#[derive(Debug, Clone)]
pub struct Event {
    pub subtype: u32,
    pub actions: Vec<Action>,
}

/// An action. Compiled games turn every action into a piece of code, so normally there's just one per event.
#[derive(Debug, Clone)]
pub struct Action {
    pub lib_id: u32,
    pub id: u32,
    pub kind: u32,
    pub use_relative: bool,
    pub is_question: bool,
    pub use_apply_to: bool,
    pub exe_type: u32,
    pub name: String,
    /// Index into [`GmsData::code`], or -1
    pub code: i32,
    pub argument_count: u32,
    pub who: i32,
    pub relative: bool,
    pub is_not: bool,
}

#[derive(Debug, Clone)]
pub struct Room {
    pub name: String,
    pub caption: String,
    pub width: u32,
    pub height: u32,
    pub speed: u32,
    pub persistent: bool,
    pub colour: u32,
    pub show_colour: bool,
    pub creation_code: i32,
    /// Flags: 1 for views enabled
    pub flags: u32,
    pub backgrounds: Vec<RoomBackground>,
    pub views: Vec<RoomView>,
    pub instances: Vec<RoomInstance>,
    pub tiles: Vec<RoomTile>,
}

#[derive(Debug, Clone)]
pub struct RoomBackground {
    pub visible: bool,
    pub foreground: bool,
    pub background: i32,
    pub x: i32,
    pub y: i32,
    pub tile_x: bool,
    pub tile_y: bool,
    pub hspeed: i32,
    pub vspeed: i32,
    pub stretch: bool,
}

#[derive(Debug, Clone)]
pub struct RoomView {
    pub visible: bool,
    pub view_x: i32,
    pub view_y: i32,
    pub view_w: i32,
    pub view_h: i32,
    pub port_x: i32,
    pub port_y: i32,
    pub port_w: i32,
    pub port_h: i32,
    pub border_x: u32,
    pub border_y: u32,
    pub speed_x: i32,
    pub speed_y: i32,
    pub follow: i32,
}

#[derive(Debug, Clone)]
pub struct RoomInstance {
    pub x: i32,
    pub y: i32,
    pub object: i32,
    pub id: u32,
    pub creation_code: i32,
    pub scale_x: f32,
    pub scale_y: f32,
    /// Blend colour, with alpha in the top byte
    pub colour: u32,
    pub angle: f32,
    /// Code run before the instance's create event, or -1. Only some versions have it.
    pub pre_create_code: i32,
}

#[derive(Debug, Clone)]
pub struct RoomTile {
    pub x: i32,
    pub y: i32,
    pub background: i32,
    pub source_x: u32,
    pub source_y: u32,
    pub width: u32,
    pub height: u32,
    pub depth: i32,
    pub id: u32,
    pub scale_x: f32,
    pub scale_y: f32,
    /// Blend colour, with alpha in the top byte
    pub colour: u32,
}

/// A piece of code: an event, a script, a room's or an instance's creation code
#[derive(Debug, Clone)]
pub struct Code {
    pub name: String,
    pub locals: u16,
    pub arguments: u16,
    /// Bytecode, with variable and function references resolved (see [`bytecode`])
    pub words: Box<[u32]>,
}

#[derive(Debug, Clone)]
pub struct Variable {
    pub name: String,
    /// -1 for instance variables, -5 for globals, -7 for locals; built-in variables are also -1 or -5
    pub instance_type: i32,
    pub id: i32,
    pub occurrences: u32,
}

#[derive(Debug, Clone)]
pub struct Function {
    pub name: String,
    pub occurrences: u32,
}

/// The names of a piece of code's local variables
#[derive(Debug, Clone)]
pub struct CodeLocals {
    pub name: String,
    pub locals: Vec<(u32, String)>,
}

/// What a quick look at a data file finds (see [`summarize`])
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Summary {
    pub bytecode_version: u8,
    /// Whether the game has bytecode. YYC games don't: their code was compiled into the exe.
    pub has_code: bool,
    /// The first number of the version of GameMaker: 1 for GameMaker: Studio, 2 for GameMaker Studio 2 and later
    pub major: u32,
    /// [`General::info`]
    pub info: u32,
}

/// Looks at a data file without reading it all: only the chunks' headers and the start of GEN8 are read. The file
/// starts at the reader's position. Returns None if it isn't a data file.
pub fn summarize(r: &mut (impl std::io::Read + std::io::Seek)) -> Option<Summary> {
    use std::io::SeekFrom;
    let start = r.stream_position().ok()?;
    let mut head = [0u8; 8];
    r.read_exact(&mut head).ok()?;
    if &head[..4] != b"FORM" {
        return None
    }
    let end = start + 8 + u64::from(u32::from_le_bytes([head[4], head[5], head[6], head[7]]));
    let mut at = start + 8;
    let (mut bytecode_version, mut has_code, mut major, mut info) = (None, false, 0, 0);
    while at + 8 <= end {
        r.seek(SeekFrom::Start(at)).ok()?;
        r.read_exact(&mut head).ok()?;
        let len = u64::from(u32::from_le_bytes([head[4], head[5], head[6], head[7]]));
        match &head[..4] {
            b"GEN8" => {
                // As in `parse_general`
                let mut general = [0u8; 72];
                r.read_exact(&mut general[..len.min(72) as usize]).ok()?;
                bytecode_version = Some(general[1]).filter(|_| len >= 2);
                (major, info) = (u32_at(&general, 44).ok()?, u32_at(&general, 68).ok()?);
            },
            // An empty chunk is the same as a missing one (see `parse`)
            b"CODE" => has_code = len >= 4,
            _ => (),
        }
        at += 8 + len;
    }
    Some(Summary { bytecode_version: bytecode_version?, has_code, major, info })
}

/// Finds data built into an exe (games can be built as a single exe): the offset of its "FORM" header.
pub fn find_in_exe(exe: &[u8]) -> Option<usize> {
    // memchr's search is many times faster than comparing at every byte, which matters because this also runs on
    // GM8 games (their exes can be tens of MB)
    memchr::memmem::find_iter(exe, b"FORM").find(|&at| {
        exe.get(at + 8..at + 12) == Some(b"GEN8")
            && u32_at(exe, at + 4).map_or(false, |len| len as usize <= exe.len() - at - 8)
    })
}

impl GmsData {
    /// Reads a data file. `raw` must start with its "FORM" header.
    pub fn parse(raw: Vec<u8>) -> Result<Self> {
        let mut raw = raw;
        let chunks = read_chunks(&raw)?;
        // An empty chunk is the same as a missing one
        let chunk =
            |name: &[u8; 4]| chunks.iter().find(|c| &c.name == name && c.range.len() >= 4).map(|c| c.range.clone());
        let required = |name: &[u8; 4]| {
            chunk(name).ok_or_else(|| Error(format!("the data file has no {} chunk", String::from_utf8_lossy(name))))
        };

        let general = parse_general(&raw, required(b"GEN8")?).map_err(ctx("GEN8"))?;
        if !(15..=16).contains(&general.bytecode_version) {
            bail!(
                "bytecode version {} isn't supported (only GameMaker: Studio 1.4's versions 15 and 16 are)",
                general.bytecode_version
            );
        }
        let data = &raw[..];

        let strings = list(data, required(b"STRG")?, |r, ptr| {
            Ok(Box::from(string_at(r, ptr + 4)?))
        })?;

        let texture_items = list(data, required(b"TPAG")?, |data, ptr| {
            let mut r = Reader::at(data, ptr);
            Ok(TextureItem {
                source_x: r.u16()?,
                source_y: r.u16()?,
                source_w: r.u16()?,
                source_h: r.u16()?,
                target_x: r.u16()?,
                target_y: r.u16()?,
                target_w: r.u16()?,
                target_h: r.u16()?,
                bound_w: r.u16()?,
                bound_h: r.u16()?,
                page: r.u16()?,
            })
        })?;
        let texture_ptrs = Reader::at(data, required(b"TPAG")?.start).pointer_list()?;
        let tpag: HashMap<usize, usize> = texture_ptrs.iter().enumerate().map(|(i, &p)| (p, i)).collect();
        let texture_item = |ptr: usize| -> Result<Option<usize>> {
            if ptr == 0 {
                Ok(None)
            } else {
                tpag.get(&ptr).copied().map(Some).ok_or_else(|| Error(format!("no texture item at {:#x}", ptr)))
            }
        };

        let textures = list(data, required(b"TXTR")?, |data, ptr| texture_png(data, ptr)).map_err(ctx("TXTR"))?;
        let audio = match chunk(b"AUDO") {
            Some(range) => audio_list(data, range)?,
            None => Vec::new(),
        };

        let sounds = optional_list(data, chunk(b"SOND"), |data, ptr| {
            let mut r = Reader::at(data, ptr);
            Ok(Sound {
                name: r.string()?,
                flags: r.u32()?,
                kind: r.string()?,
                file: r.string()?,
                effects: r.u32()?,
                volume: r.f32()?,
                pitch: r.f32()?,
                group: r.i32()?,
                audio: r.i32()?,
            })
        })?;
        let audio_groups = match chunk(b"AGRP") {
            Some(range) => list(data, range, |data, ptr| Reader::at(data, ptr).string())?,
            None => Vec::new(),
        };

        let sprites = optional_list(data, chunk(b"SPRT"), |data, ptr| parse_sprite(data, ptr, &texture_item)).map_err(ctx("SPRT"))?;
        let backgrounds = optional_list(data, chunk(b"BGND"), |data, ptr| {
            let mut r = Reader::at(data, ptr);
            Ok(Background {
                name: r.string()?,
                transparent: r.bool()?,
                smooth: r.bool()?,
                preload: r.bool()?,
                texture: texture_item(r.ptr()?)?,
            })
        })?;
        let paths = optional_list(data, chunk(b"PATH"), |data, ptr| {
            let mut r = Reader::at(data, ptr);
            let name = r.string()?;
            let smooth = r.bool()?;
            let closed = r.bool()?;
            let precision = r.u32()?;
            let count = r.u32()?;
            let points = (0..count)
                .map(|_| Ok(PathPoint { x: r.f32()?, y: r.f32()?, speed: r.f32()? }))
                .collect::<Result<_>>()?;
            Ok(Path { name, smooth, closed, precision, points })
        })?;
        let scripts = optional_list(data, chunk(b"SCPT"), |data, ptr| {
            let mut r = Reader::at(data, ptr);
            Ok(Script { name: r.string()?, code: r.i32()? })
        })?;
        let global_scripts = match chunk(b"GLOB") {
            Some(range) => {
                let mut r = Reader::at(data, range.start);
                let count = r.u32()?;
                (0..count).map(|_| r.i32()).collect::<Result<_>>()?
            },
            None => Vec::new(),
        };
        let fonts = optional_list(data, chunk(b"FONT"), |data, ptr| parse_font(data, ptr, &texture_item)).map_err(ctx("FONT"))?;
        let shaders = optional_list(data, chunk(b"SHDR"), |data, ptr| {
            let mut r = Reader::at(data, ptr);
            let name = r.string()?;
            let _kind = r.u32()?;
            let vertex = r.string()?;
            let fragment = r.string()?;
            // GLSL 1.20 and HLSL 9 sources, and HLSL 11 blobs
            for _ in 0..6 {
                r.u32()?;
            }
            let count = r.u32()?;
            let attributes = (0..count).map(|_| r.string()).collect::<Result<_>>()?;
            Ok(Shader { name, vertex, fragment, attributes })
        })
        .map_err(ctx("SHDR"))?;
        let timelines = optional_list(data, chunk(b"TMLN"), |data, ptr| {
            let mut r = Reader::at(data, ptr);
            let name = r.string()?;
            let count = r.u32()?;
            let mut moments = Vec::with_capacity(count as usize);
            for _ in 0..count {
                let step = r.u32()?;
                let actions = parse_actions(data, r.ptr()?)?;
                moments.push((step, actions));
            }
            Ok(Timeline { name, moments })
        })?;
        let objects = optional_list(data, chunk(b"OBJT"), parse_object).map_err(ctx("OBJT"))?;
        let instance_size = match chunk(b"ROOM") {
            Some(range) => room_instance_size(data, range)?,
            None => 36,
        };
        let rooms = optional_list(data, chunk(b"ROOM"), |data, ptr| parse_room(data, ptr, instance_size)).map_err(ctx("ROOM"))?;

        // Variables, functions and code. YYC games compile their code into the exe and leave these chunks empty.
        let yyc = chunk(b"CODE").is_none();
        let CodeTables { code, variables, variable_counts, functions, code_locals } = if yyc {
            CodeTables::default()
        } else {
            parse_code(&mut raw, required(b"VARI")?, required(b"FUNC")?, required(b"CODE")?)?
        };

        Ok(Self {
            raw: raw.into_boxed_slice(),
            chunks,
            yyc,
            general,
            sounds,
            audio_groups,
            sprites,
            backgrounds,
            paths,
            scripts,
            global_scripts,
            fonts,
            shaders,
            timelines,
            objects,
            rooms,
            texture_items,
            code,
            variables,
            variable_counts,
            functions,
            code_locals,
            strings,
            textures,
            audio,
        })
    }

    /// The number of texture pages
    pub fn texture_count(&self) -> usize {
        self.textures.len()
    }

    /// A texture page, as a PNG file
    pub fn texture_png(&self, index: usize) -> Option<&[u8]> {
        self.textures.get(index).map(|r| &self.raw[r.clone()])
    }

    /// The number of embedded audio files
    pub fn audio_count(&self) -> usize {
        self.audio.len()
    }

    /// An embedded audio file (a WAV or an OGG Vorbis file)
    pub fn audio_data(&self, index: usize) -> Option<&[u8]> {
        self.audio.get(index).map(|r| &self.raw[r.clone()])
    }

    /// The code at an index from an asset, if it's there
    pub fn code_at(&self, index: i32) -> Option<&Code> {
        usize::try_from(index).ok().and_then(|i| self.code.get(i))
    }
}

#[derive(Default)]
struct CodeTables {
    code: Vec<Code>,
    variables: Vec<Variable>,
    variable_counts: [u32; 3],
    functions: Vec<Function>,
    code_locals: Vec<CodeLocals>,
}

/// Reads the variable, function and code chunks, and turns the code's references into indices
fn parse_code(raw: &mut [u8], vari: Range<usize>, func: Range<usize>, code: Range<usize>) -> Result<CodeTables> {
    let data = &*raw;
    let in_vari = |e: Error| Error(format!("VARI: {}", e));
    let mut r = Reader::at(data, vari.start);
    let variable_counts = [r.u32()?, r.u32()?, r.u32()?];
    let mut variables = Vec::new();
    let mut variable_chains = Vec::new();
    while r.pos() + 20 <= vari.end {
        let name = r.string().map_err(in_vari)?;
        let instance_type = r.i32()?;
        let id = r.i32()?;
        let occurrences = r.u32()?;
        let first = r.i32()?;
        variables.push(Variable { name, instance_type, id, occurrences });
        variable_chains.push((first, occurrences));
    }

    let in_func = |e: Error| Error(format!("FUNC: {}", e));
    let mut r = Reader::at(data, func.start);
    let count = r.u32()?;
    if count as usize > func.len() / 12 {
        return Err(in_func(Error(format!("claims {} functions", count))))
    }
    let mut functions = Vec::with_capacity(count as usize);
    let mut function_chains = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let name = r.string().map_err(in_func)?;
        let occurrences = r.u32()?;
        let first = r.i32()?;
        functions.push(Function { name, occurrences });
        function_chains.push((first, occurrences));
    }
    let mut code_locals = Vec::new();
    if r.pos() + 4 <= func.end {
        let count = r.u32()?;
        for _ in 0..count {
            let local_count = r.u32()?;
            let name = r.string().map_err(in_func)?;
            let locals = (0..local_count).map(|_| Ok((r.u32()?, r.string()?))).collect::<Result<_>>().map_err(in_func)?;
            code_locals.push(CodeLocals { name, locals });
        }
    }

    let code_entries = list(data, code, |data, ptr| {
        let mut r = Reader::at(data, ptr);
        let name = r.string()?;
        let len = r.u32()? as usize;
        let locals = r.u16()?;
        let arguments = r.u16()?;
        let at = r.pos();
        let relative = r.i32()?;
        let offset = r.u32()? as usize;
        let start = (at as i64 + i64::from(relative)) as usize + offset;
        if len % 4 != 0 || start + len > data.len() {
            bail!("code {} has a bad position or length ({:#x}, {} bytes)", name, start, len);
        }
        Ok((name, locals, arguments, start..start + len))
    })
    .map_err(|e| Error(format!("CODE: {}", e)))?;

    // Turn reference chains into indices
    for (index, &(first, occurrences)) in variable_chains.iter().enumerate() {
        resolve_chain(raw, first, occurrences, index, &[
            bytecode::op::PUSH,
            bytecode::op::PUSHLOC,
            bytecode::op::PUSHGLB,
            bytecode::op::PUSHBLTN,
            bytecode::op::POP,
        ])
        .map_err(|e| Error(format!("variable {}: {}", variables[index].name, e)))?;
    }
    for (index, &(first, occurrences)) in function_chains.iter().enumerate() {
        resolve_chain(raw, first, occurrences, index, &[bytecode::op::CALL])
            .map_err(|e| Error(format!("function {}: {}", functions[index].name, e)))?;
    }
    let code = code_entries
        .into_iter()
        .map(|(name, locals, arguments, range)| {
            let words = raw[range].chunks_exact(4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]])).collect();
            Code { name, locals, arguments, words }
        })
        .collect();
    Ok(CodeTables { code, variables, variable_counts, functions, code_locals })
}

fn read_chunks(raw: &[u8]) -> Result<Vec<Chunk>> {
    let mut r = Reader::at(raw, 0);
    if r.bytes(4)? != b"FORM" {
        bail!("not a GameMaker: Studio data file (it doesn't start with FORM)");
    }
    let end = (8 + r.u32()? as usize).min(raw.len());
    let mut chunks = Vec::new();
    while r.pos() + 8 <= end {
        let mut name = [0; 4];
        name.copy_from_slice(r.bytes(4)?);
        let len = r.u32()? as usize;
        let start = r.pos();
        if start + len > raw.len() {
            bail!("chunk {} at {:#x} goes past the end of the file", String::from_utf8_lossy(&name), start - 8);
        }
        chunks.push(Chunk { name, range: start..start + len });
        r = Reader::at(raw, start + len);
    }
    Ok(chunks)
}

/// Reads a list (a count, then pointers) at the start of `range`, reading each entry with `read`
fn list<T>(data: &[u8], range: Range<usize>, read: impl Fn(&[u8], usize) -> Result<T>) -> Result<Vec<T>> {
    let ptrs = Reader::at(data, range.start).pointer_list()?;
    ptrs.into_iter().map(|ptr| read(data, ptr)).collect()
}

/// Like [`list`], for asset lists: a null pointer is a missing asset
fn optional_list<T>(
    data: &[u8],
    range: Option<Range<usize>>,
    read: impl Fn(&[u8], usize) -> Result<T>,
) -> Result<Vec<Option<T>>> {
    match range {
        Some(range) => list(data, range, |data, ptr| if ptr == 0 { Ok(None) } else { read(data, ptr).map(Some) }),
        None => Ok(Vec::new()),
    }
}

fn parse_general(data: &[u8], range: Range<usize>) -> Result<General> {
    let mut r = Reader::at(data, range.start);
    let disable_debugger = r.u8()? != 0;
    let bytecode_version = r.u8()?;
    let _unknown = r.u16()?;
    let file_name = r.string()?;
    let config = r.string()?;
    let last_object = r.u32()?;
    let last_tile = r.u32()?;
    let game_id = r.u32()?;
    let _guid = r.bytes(16)?;
    let name = r.string()?;
    let version = [r.u32()?, r.u32()?, r.u32()?, r.u32()?];
    let window_width = r.u32()?;
    let window_height = r.u32()?;
    let info = r.u32()?;
    let _license_crc = r.u32()?;
    let _license_md5 = r.bytes(16)?;
    let _timestamp = r.u64()?;
    let display_name = r.string()?;
    let _active_targets = r.u64()?;
    let _function_classifications = r.u64()?;
    let steam_app_id = r.i32()?;
    if bytecode_version >= 14 {
        let _debugger_port = r.u32()?;
    }
    let count = r.u32()?;
    if count as usize > (range.end.saturating_sub(r.pos())) / 4 {
        bail!("the room order claims {} rooms", count);
    }
    let room_order = (0..count).map(|_| r.i32()).collect::<Result<_>>()?;
    Ok(General {
        disable_debugger,
        bytecode_version,
        file_name,
        config,
        last_object,
        last_tile,
        game_id,
        name,
        version,
        window_width,
        window_height,
        info,
        display_name,
        steam_app_id,
        room_order,
    })
}

/// Finds the PNG file a texture page entry points to, and its length
fn texture_png(data: &[u8], entry: usize) -> Result<Range<usize>> {
    const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
    // GameMaker: Studio 1.4 keeps a flag and then the pointer; look at the first few fields to be safe
    let mut r = Reader::at(data, entry);
    for _ in 0..4 {
        let ptr = r.ptr()?;
        if data.get(ptr..ptr + 8) == Some(SIGNATURE) {
            // Walk the PNG's chunks to its end
            let mut at = ptr + 8;
            loop {
                let len = data
                    .get(at..at + 4)
                    .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize)
                    .ok_or_else(|| Error(format!("PNG at {:#x} goes past the end of the file", ptr)))?;
                let kind = data.get(at + 4..at + 8).unwrap_or_default();
                at += 12 + len;
                if at > data.len() {
                    bail!("PNG at {:#x} goes past the end of the file", ptr);
                }
                if kind == b"IEND" {
                    return Ok(ptr..at)
                }
            }
        }
    }
    bail!("texture page entry at {:#x} doesn't point to a PNG file", entry)
}

fn parse_sprite(data: &[u8], ptr: usize, texture_item: &impl Fn(usize) -> Result<Option<usize>>) -> Result<Sprite> {
    let mut r = Reader::at(data, ptr);
    let name = r.string()?;
    let width = r.u32()?;
    let height = r.u32()?;
    let bbox_left = r.i32()?;
    let bbox_right = r.i32()?;
    let bbox_bottom = r.i32()?;
    let bbox_top = r.i32()?;
    let transparent = r.bool()?;
    let smooth = r.bool()?;
    let preload = r.bool()?;
    let bbox_mode = r.u32()?;
    let collision_kind = r.u32()?;
    let origin_x = r.i32()?;
    let origin_y = r.i32()?;
    if r.clone().i32()? == -1 {
        // A newer layout with a version number and a sprite kind
        r.i32()?;
        let version = r.u32()?;
        let kind = r.u32()?;
        if version >= 2 {
            r.f32()?; // playback speed
            r.u32()?; // and its unit
        }
        if kind != 0 {
            bail!("sprite {} is of a kind that isn't supported ({})", name, kind);
        }
        if version >= 3 {
            bail!("sprite {} uses a layout that isn't supported (version {})", name, version);
        }
    }
    let count = r.u32()?;
    if count > 100_000 {
        bail!("sprite {} claims {} frames", name, count);
    }
    let frames = (0..count).map(|_| texture_item(r.ptr()?)).collect::<Result<_>>()?;
    let mask_count = r.u32()?;
    if mask_count > 100_000 {
        bail!("sprite {} claims {} collision masks", name, mask_count);
    }
    let mask_len = ((width as usize + 7) / 8) * height as usize;
    let masks = (0..mask_count).map(|_| r.bytes(mask_len).map(Box::from)).collect::<Result<_>>()?;
    Ok(Sprite {
        name,
        width,
        height,
        bbox_left,
        bbox_right,
        bbox_bottom,
        bbox_top,
        transparent,
        smooth,
        preload,
        bbox_mode,
        collision_kind,
        origin_x,
        origin_y,
        frames,
        masks,
    })
}

fn parse_font(data: &[u8], ptr: usize, texture_item: &impl Fn(usize) -> Result<Option<usize>>) -> Result<Font> {
    let mut r = Reader::at(data, ptr);
    let name = r.string()?;
    let display_name = r.string()?;
    let size = r.u32()?;
    let bold = r.bool()?;
    let italic = r.bool()?;
    let range_start = r.u16()?;
    let charset = r.u8()?;
    let antialias = r.u8()?;
    let range_end = r.u32()?;
    let texture = texture_item(r.ptr()?)?;
    let scale_x = r.f32()?;
    let scale_y = r.f32()?;
    let glyphs = r
        .pointer_list()?
        .into_iter()
        .map(|ptr| {
            let mut r = Reader::at(data, ptr);
            Ok(Glyph {
                character: r.u16()?,
                x: r.u16()?,
                y: r.u16()?,
                w: r.u16()?,
                h: r.u16()?,
                shift: r.i16()?,
                offset: r.i16()?,
            })
        })
        .collect::<Result<_>>()?;
    Ok(Font {
        name,
        display_name,
        size,
        bold,
        italic,
        range_start,
        charset,
        antialias,
        range_end,
        texture,
        scale_x,
        scale_y,
        glyphs,
    })
}

fn parse_actions(data: &[u8], ptr: usize) -> Result<Vec<Action>> {
    Reader::at(data, ptr)
        .pointer_list()?
        .into_iter()
        .map(|ptr| {
            let mut r = Reader::at(data, ptr);
            let action = Action {
                lib_id: r.u32()?,
                id: r.u32()?,
                kind: r.u32()?,
                use_relative: r.bool()?,
                is_question: r.bool()?,
                use_apply_to: r.bool()?,
                exe_type: r.u32()?,
                name: r.string()?,
                code: r.i32()?,
                argument_count: r.u32()?,
                who: r.i32()?,
                relative: r.bool()?,
                is_not: r.bool()?,
            };
            Ok(action)
        })
        .collect()
}

fn parse_object(data: &[u8], ptr: usize) -> Result<Object> {
    let mut r = Reader::at(data, ptr);
    let name = r.string()?;
    let sprite = r.i32()?;
    let visible = r.bool()?;
    let solid = r.bool()?;
    let depth = r.i32()?;
    let persistent = r.bool()?;
    let parent = r.i32()?;
    let mask = r.i32()?;
    let uses_physics = r.bool()?;
    let _is_sensor = r.bool()?;
    let _collision_shape = r.u32()?;
    let _density = r.f32()?;
    let _restitution = r.f32()?;
    let _group = r.u32()?;
    let _linear_damping = r.f32()?;
    let _angular_damping = r.f32()?;
    let vertex_count = r.i32()?;
    let _friction = r.f32()?;
    let _awake = r.bool()?;
    let _kinematic = r.bool()?;
    if !(0..=10_000).contains(&vertex_count) {
        bail!("object {} claims {} physics vertices", name, vertex_count);
    }
    r.bytes(vertex_count as usize * 8)?;
    let events = r
        .pointer_list()?
        .into_iter()
        .map(|ptr| {
            Reader::at(data, ptr)
                .pointer_list()?
                .into_iter()
                .map(|ptr| {
                    let mut r = Reader::at(data, ptr);
                    let subtype = r.u32()?;
                    let actions = parse_actions(data, r.pos())?;
                    Ok(Event { subtype, actions })
                })
                .collect::<Result<Vec<_>>>()
        })
        .collect::<Result<_>>()
        .map_err(|e| Error(format!("object {}: {}", name, e)))?;
    Ok(Object { name, sprite, visible, solid, depth, persistent, parent, mask, uses_physics, events })
}

/// The size of a room instance record: 36 bytes, or 40 in versions that added pre-create code. It's told by the
/// distance between two records, which follow each other.
fn room_instance_size(data: &[u8], range: Range<usize>) -> Result<usize> {
    for room in Reader::at(data, range.start).pointer_list()? {
        if room == 0 {
            continue
        }
        let instances = Reader::at(data, room + 48).ptr()?;
        let ptrs = Reader::at(data, instances).pointer_list()?;
        if let [first, second, ..] = ptrs[..] {
            return match second.wrapping_sub(first) {
                36 => Ok(36),
                40 => Ok(40),
                other => Err(Error(format!("room instances are {} bytes apart, which isn't a known layout", other))),
            }
        }
    }
    Ok(36)
}

fn parse_room(data: &[u8], ptr: usize, instance_size: usize) -> Result<Room> {
    let mut r = Reader::at(data, ptr);
    let name = r.string()?;
    let caption = r.string()?;
    let width = r.u32()?;
    let height = r.u32()?;
    let speed = r.u32()?;
    let persistent = r.bool()?;
    let colour = r.u32()?;
    let show_colour = r.bool()?;
    let creation_code = r.i32()?;
    let flags = r.u32()?;
    let backgrounds_ptr = r.ptr()?;
    let views_ptr = r.ptr()?;
    let instances_ptr = r.ptr()?;
    let tiles_ptr = r.ptr()?;

    let backgrounds = list(data, backgrounds_ptr..backgrounds_ptr, |data, ptr| {
        let mut r = Reader::at(data, ptr);
        Ok(RoomBackground {
            visible: r.bool()?,
            foreground: r.bool()?,
            background: r.i32()?,
            x: r.i32()?,
            y: r.i32()?,
            tile_x: r.bool()?,
            tile_y: r.bool()?,
            hspeed: r.i32()?,
            vspeed: r.i32()?,
            stretch: r.bool()?,
        })
    })?;
    let views = list(data, views_ptr..views_ptr, |data, ptr| {
        let mut r = Reader::at(data, ptr);
        Ok(RoomView {
            visible: r.bool()?,
            view_x: r.i32()?,
            view_y: r.i32()?,
            view_w: r.i32()?,
            view_h: r.i32()?,
            port_x: r.i32()?,
            port_y: r.i32()?,
            port_w: r.i32()?,
            port_h: r.i32()?,
            border_x: r.u32()?,
            border_y: r.u32()?,
            speed_x: r.i32()?,
            speed_y: r.i32()?,
            follow: r.i32()?,
        })
    })?;
    let instances = list(data, instances_ptr..instances_ptr, |data, ptr| {
        let mut r = Reader::at(data, ptr);
        Ok(RoomInstance {
            x: r.i32()?,
            y: r.i32()?,
            object: r.i32()?,
            id: r.u32()?,
            creation_code: r.i32()?,
            scale_x: r.f32()?,
            scale_y: r.f32()?,
            colour: r.u32()?,
            angle: r.f32()?,
            pre_create_code: if instance_size == 40 { r.i32()? } else { -1 },
        })
    })?;
    let tiles = list(data, tiles_ptr..tiles_ptr, |data, ptr| {
        let mut r = Reader::at(data, ptr);
        Ok(RoomTile {
            x: r.i32()?,
            y: r.i32()?,
            background: r.i32()?,
            source_x: r.u32()?,
            source_y: r.u32()?,
            width: r.u32()?,
            height: r.u32()?,
            depth: r.i32()?,
            id: r.u32()?,
            scale_x: r.f32()?,
            scale_y: r.f32()?,
            colour: r.u32()?,
        })
    })?;
    Ok(Room {
        name,
        caption,
        width,
        height,
        speed,
        persistent,
        colour,
        show_colour,
        creation_code,
        flags,
        backgrounds,
        views,
        instances,
        tiles,
    })
}

/// Follows a variable's or function's chain of references through the code, replacing each with `index`. Each
/// reference is the word after its instruction, and its low 27 bits are the distance from this instruction to the
/// next one that refers to the same thing.
fn resolve_chain(raw: &mut [u8], first: i32, occurrences: u32, index: usize, opcodes: &[u8]) -> Result<()> {
    if occurrences == 0 {
        return Ok(())
    }
    let mut at = usize::try_from(first).map_err(|_| Error(format!("chain starts at {}", first)))?;
    for i in 0..occurrences {
        let word = u32_at(raw, at)?;
        if !opcodes.contains(&bytecode::opcode(word)) {
            bail!("reference {} of {} at {:#x} isn't on an expected instruction ({:#010x})", i + 1, occurrences, at, word);
        }
        let reference = u32_at(raw, at + 4)?;
        put_u32(raw, at + 4, (reference & 0xF800_0000) | index as u32)?;
        at += (reference & 0x07FF_FFFF) as usize;
    }
    Ok(())
}

/// Adds the name of the chunk being read to an error
fn ctx(chunk: &'static str) -> impl Fn(Error) -> Error {
    move |e| Error(format!("{}: {}", chunk, e))
}

#[cfg(test)]
mod summary_tests {
    use super::*;

    /// A data file with the given chunks (name and contents)
    fn data_file(chunks: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
        let mut body = Vec::new();
        for (name, contents) in chunks {
            body.extend_from_slice(*name);
            body.extend_from_slice(&(contents.len() as u32).to_le_bytes());
            body.extend_from_slice(contents);
        }
        let mut file = b"FORM".to_vec();
        file.extend_from_slice(&(body.len() as u32).to_le_bytes());
        file.extend_from_slice(&body);
        file
    }

    #[test]
    fn summarizes_bytecode_and_yyc_games() {
        let bytecode = data_file(&[(b"GEN8", &[0, 16, 0, 0]), (b"TXTR", &[1, 2, 3, 4]), (b"CODE", &[0, 0, 0, 0])]);
        let summary = summarize(&mut std::io::Cursor::new(&bytecode[..]));
        assert_eq!(summary, Some(Summary { bytecode_version: 16, has_code: true, major: 0, info: 0 }));
        let mut general = [0; 80];
        (general[1], general[44], general[68]) = (17, 2, info::INTERPOLATE as u8);
        let yyc = data_file(&[(b"GEN8", &general), (b"CODE", &[])]);
        let summary = summarize(&mut std::io::Cursor::new(&yyc[..]));
        assert_eq!(summary, Some(Summary { bytecode_version: 17, has_code: false, major: 2, info: info::INTERPOLATE }));
        // Data further into a file, as when it's built into an exe
        let mut exe = b"MZ and so on".to_vec();
        exe.extend_from_slice(&bytecode);
        let mut r = std::io::Cursor::new(&exe[..]);
        r.set_position(12);
        assert_eq!(summarize(&mut r).map(|s| s.bytecode_version), Some(16));
        assert_eq!(summarize(&mut std::io::Cursor::new(&b"not a data file"[..])), None);
    }
}

/// Where each sound in an AUDO chunk is
fn audio_list(data: &[u8], range: Range<usize>) -> Result<Vec<Range<usize>>> {
    list(data, range, |data, ptr| {
        let len = u32_at(data, ptr)? as usize;
        let start = ptr + 4;
        if start + len > data.len() {
            bail!("audio at {:#x} goes past the end of the file", ptr);
        }
        Ok(start..start + len)
    })
}

/// Reads an audio group's file ("audiogroup1.dat" and so on, next to the data file), which holds the sounds of a
/// group other than the default one: a FORM with an AUDO chunk, listed as in the data file. Where each sound is in
/// `raw`, by the index in [`Sound::audio`].
pub fn audio_group(raw: &[u8]) -> Result<Vec<Range<usize>>> {
    let chunks = read_chunks(raw)?;
    match chunks.iter().find(|c| &c.name == b"AUDO") {
        Some(chunk) => audio_list(raw, chunk.range.clone()),
        None => bail!("the audio group's file has no AUDO chunk"),
    }
}
