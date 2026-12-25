//! Writes a GameMaker: Studio 1.4 data file (data.win, bytecode version 16), laid out the way GameMaker: Studio
//! 1.4.1804 lays out its own (the reader in the gmsdata crate describes the format). Only what the reference test
//! game needs is supported: code, scripts, objects, rooms, sprites with one texture page, and WAV sounds.

use std::collections::HashMap;

/// A string table. Every name and string constant is kept once; other chunks point to the text.
#[derive(Default)]
pub struct Strings {
    list: Vec<String>,
    index: HashMap<String, u32>,
}

impl Strings {
    /// The string's index in the table, adding it if it's new
    pub fn id(&mut self, s: &str) -> u32 {
        if let Some(&id) = self.index.get(s) {
            return id
        }
        let id = self.list.len() as u32;
        self.list.push(s.to_string());
        self.index.insert(s.to_string(), id);
        id
    }
}

pub struct TextureItem {
    pub source: [u16; 4],
    pub target: [u16; 4],
    pub bound: [u16; 2],
    pub page: u16,
}

pub struct Sprite {
    pub name: String,
    pub width: u32,
    pub height: u32,
    /// Left, right, bottom, top (the file's order)
    pub bbox: [i32; 4],
    /// 1 for precise masks
    pub collision_kind: u32,
    pub origin: (i32, i32),
    pub frames: Vec<usize>,
    /// One bit per pixel, rows padded to a whole byte, highest bit first
    pub masks: Vec<Vec<u8>>,
}

pub struct Sound {
    pub name: String,
    pub file: String,
    pub audio: i32,
}

pub struct Object {
    pub name: String,
    pub sprite: i32,
    pub visible: bool,
    pub solid: bool,
    pub depth: i32,
    pub persistent: bool,
    pub parent: i32,
    /// (event type, subtype, code index)
    pub events: Vec<(u32, u32, usize)>,
}

pub struct RoomInstance {
    pub x: i32,
    pub y: i32,
    pub object: i32,
    pub id: u32,
    pub creation_code: i32,
}

pub struct Room {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub speed: u32,
    pub persistent: bool,
    /// The size of the first view and of its port, if the room uses views
    pub view: Option<(i32, i32)>,
    pub colour: u32,
    pub creation_code: i32,
    pub instances: Vec<RoomInstance>,
}

/// A piece of bytecode. References are filled in when the file is written: `var_refs` and `func_refs` give the
/// index of each referencing instruction's first word, and the variable or function it refers to.
pub struct Code {
    pub name: String,
    pub words: Vec<u32>,
    /// The local variables after "arguments", which every piece of code has
    pub locals: Vec<String>,
    pub var_refs: Vec<(usize, usize)>,
    pub func_refs: Vec<(usize, usize)>,
}

pub struct Variable {
    pub name: String,
    pub instance_type: i32,
    pub id: i32,
}

pub struct Game {
    pub name: String,
    pub display_name: String,
    pub window: (u32, u32),
    pub textures: Vec<Vec<u8>>,
    pub texture_items: Vec<TextureItem>,
    pub sprites: Vec<Sprite>,
    pub sounds: Vec<Sound>,
    pub audio: Vec<Vec<u8>>,
    pub scripts: Vec<(String, usize)>,
    pub objects: Vec<Object>,
    pub rooms: Vec<Room>,
    pub code: Vec<Code>,
    pub variables: Vec<Variable>,
    pub functions: Vec<String>,
    /// The number of instance and global variable slots (the ids handed out)
    pub variable_slots: u32,
}

/// The output, and the places that must point to strings once the string table's place is known
struct Out {
    data: Vec<u8>,
    string_refs: Vec<(usize, u32)>,
}

impl Out {
    fn pos(&self) -> usize {
        self.data.len()
    }

    fn u8(&mut self, v: u8) {
        self.data.push(v);
    }

    fn u16(&mut self, v: u16) {
        self.data.extend_from_slice(&v.to_le_bytes());
    }

    fn u32(&mut self, v: u32) {
        self.data.extend_from_slice(&v.to_le_bytes());
    }

    fn i32(&mut self, v: i32) {
        self.data.extend_from_slice(&v.to_le_bytes());
    }

    fn f32(&mut self, v: f32) {
        self.data.extend_from_slice(&v.to_le_bytes());
    }

    fn u64(&mut self, v: u64) {
        self.data.extend_from_slice(&v.to_le_bytes());
    }

    fn bool(&mut self, v: bool) {
        self.u32(v as u32);
    }

    fn bytes(&mut self, v: &[u8]) {
        self.data.extend_from_slice(v);
    }

    /// A pointer to a string's text, filled in at the end
    fn string(&mut self, strings: &mut Strings, s: &str) {
        let id = strings.id(s);
        self.string_refs.push((self.pos(), id));
        self.u32(0);
    }

    fn put_u32(&mut self, at: usize, v: u32) {
        self.data[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }

    fn align(&mut self, n: usize) {
        while self.pos() % n != 0 {
            self.u8(0);
        }
    }

    /// A list: its length and room for the pointers, which `point` fills in
    fn list(&mut self, count: usize) -> usize {
        self.u32(count as u32);
        let at = self.pos();
        for _ in 0..count {
            self.u32(0);
        }
        at
    }

    /// Points entry `i` of the list at `list` to here
    fn point(&mut self, list: usize, i: usize) {
        let here = self.pos() as u32;
        self.put_u32(list + i * 4, here);
    }

    fn chunk(&mut self, name: &[u8; 4], body: impl FnOnce(&mut Self)) {
        self.bytes(name);
        let len_at = self.pos();
        self.u32(0);
        body(self);
        self.align(4);
        let len = (self.pos() - len_at - 4) as u32;
        self.put_u32(len_at, len);
    }
}

/// The parts of GEN8 that say who made the game and how: kept as Crimson Needle 3's (GameMaker: Studio 1.4.1804),
/// so the runner sees a header it knows
const LICENSE_CRC: u32 = 0xea2e_8fc6;
const LICENSE_MD5: [u8; 16] =
    [0x5d, 0x9b, 0x13, 0x5e, 0xf8, 0xb4, 0x6a, 0x18, 0xa7, 0x8e, 0xde, 0xed, 0x90, 0xd3, 0x4f, 0xb1];
const TIMESTAMP: u64 = 0x5d16_4589;
const GAME_ID: u32 = 964_861_039;
const INFO: u32 = 0x8f0;
const FUNCTION_CLASSIFICATIONS: u64 = 0x0000_bb0d_ddfe_2f74;
const OPTIONS: u64 = 0x00cc_7a34;

/// The table GameMaker: Studio 1.4 puts after the fonts
fn font_padding(out: &mut Out) {
    for i in 0..0x80u16 {
        out.u16(i);
    }
    for _ in 0..0x80 {
        out.u16(0x3f);
    }
}

impl Game {
    /// Writes the file. `strings` already holds the code's string constants.
    pub fn write(&self, mut strings: Strings) -> Vec<u8> {
        let mut out = Out { data: Vec::new(), string_refs: Vec::new() };
        out.bytes(b"FORM");
        out.u32(0);
        let last_instance = self.rooms.iter().flat_map(|r| r.instances.iter().map(|i| i.id)).max().unwrap_or(100000);

        out.chunk(b"GEN8", |o| {
            o.u8(1); // the debugger is off
            o.u8(16); // bytecode version
            o.u16(0);
            o.string(&mut strings, &self.name); // also names the folder the game saves in
            o.string(&mut strings, "Default");
            o.u32(last_instance);
            o.u32(10_000_000);
            o.u32(GAME_ID);
            o.bytes(&[0; 16]);
            o.string(&mut strings, &self.name);
            for v in [1, 0, 0, 1804] {
                o.u32(v);
            }
            o.u32(self.window.0);
            o.u32(self.window.1);
            o.u32(INFO);
            o.u32(LICENSE_CRC);
            o.bytes(&LICENSE_MD5);
            o.u64(TIMESTAMP);
            o.string(&mut strings, &self.display_name);
            o.u64(0);
            o.u64(FUNCTION_CLASSIFICATIONS);
            o.i32(0); // Steam app id
            o.u32(6502); // debugger port
            o.u32(self.rooms.len() as u32);
            for i in 0..self.rooms.len() {
                o.u32(i as u32);
            }
        });

        out.chunk(b"OPTN", |o| {
            o.u32(0x8000_0000);
            o.u32(2);
            o.u64(OPTIONS);
            o.i32(-1); // scale
            for _ in 0..6 {
                o.u32(0); // window colour, colour depth, resolution, frequency, vertex sync, priority
            }
            for _ in 0..3 {
                o.u32(0); // back, front and loading images
            }
            o.u32(255); // loading image alpha
            o.u32(2);
            o.string(&mut strings, "@@SleepMargin");
            o.string(&mut strings, "11");
            o.string(&mut strings, "@@DrawColour");
            o.string(&mut strings, "4294967295");
        });

        out.chunk(b"LANG", |o| {
            o.u32(1);
            o.u32(0);
            o.u32(0);
        });
        out.chunk(b"EXTN", |o| o.u32(0));

        out.chunk(b"SOND", |o| {
            let list = o.list(self.sounds.len());
            for (i, s) in self.sounds.iter().enumerate() {
                o.point(list, i);
                o.string(&mut strings, &s.name);
                o.u32(0x65); // an embedded, uncompressed sound
                o.string(&mut strings, ".wav");
                o.string(&mut strings, &s.file);
                o.u32(0); // effects
                o.f32(1.0); // volume
                o.f32(0.0); // pitch
                o.i32(0); // audio group
                o.i32(s.audio);
            }
        });
        out.chunk(b"AGRP", |o| o.u32(0));

        // Sprites point to texture items, which come later: their places are filled in then
        let mut item_refs: Vec<(usize, usize)> = Vec::new();
        out.chunk(b"SPRT", |o| {
            let list = o.list(self.sprites.len());
            for (i, s) in self.sprites.iter().enumerate() {
                o.point(list, i);
                o.string(&mut strings, &s.name);
                o.u32(s.width);
                o.u32(s.height);
                for v in s.bbox {
                    o.i32(v);
                }
                // Transparent, smooth, preload: as Crimson Needle 3 has them
                o.bool(false);
                o.bool(false);
                o.bool(false);
                o.u32(0); // bounding box mode: automatic
                o.u32(s.collision_kind);
                o.i32(s.origin.0);
                o.i32(s.origin.1);
                o.u32(s.frames.len() as u32);
                for &frame in &s.frames {
                    item_refs.push((o.pos(), frame));
                    o.u32(0);
                }
                o.u32(s.masks.len() as u32);
                for mask in &s.masks {
                    o.bytes(mask);
                }
                o.align(4);
            }
        });
        for name in [b"BGND", b"PATH"] {
            out.chunk(name, |o| o.u32(0));
        }
        out.chunk(b"SCPT", |o| {
            let list = o.list(self.scripts.len());
            for (i, (name, code)) in self.scripts.iter().enumerate() {
                o.point(list, i);
                o.string(&mut strings, name);
                o.u32(*code as u32);
            }
        });
        for name in [b"GLOB", b"SHDR"] {
            out.chunk(name, |o| o.u32(0));
        }
        out.chunk(b"FONT", |o| {
            o.u32(0);
            font_padding(o);
        });
        out.chunk(b"TMLN", |o| o.u32(0));

        out.chunk(b"OBJT", |o| {
            let list = o.list(self.objects.len());
            for (i, obj) in self.objects.iter().enumerate() {
                o.point(list, i);
                o.string(&mut strings, &obj.name);
                o.i32(obj.sprite);
                o.bool(obj.visible);
                o.bool(obj.solid);
                o.i32(obj.depth);
                o.bool(obj.persistent);
                o.i32(obj.parent);
                o.i32(-1); // mask
                // Physics, unused: the values GameMaker: Studio gives a new object
                o.bool(false);
                o.bool(false);
                o.u32(0);
                o.f32(0.5);
                o.f32(0.1);
                o.u32(0);
                o.f32(0.1);
                o.f32(0.1);
                o.i32(0);
                o.f32(0.2);
                o.bool(true);
                o.bool(false);
                // Thirteen kinds of event, each a list of events, each a list of actions
                let kinds = o.list(13);
                for kind in 0..13u32 {
                    o.point(kinds, kind as usize);
                    let mut events: Vec<&(u32, u32, usize)> = obj.events.iter().filter(|e| e.0 == kind).collect();
                    events.sort_by_key(|e| e.1);
                    let event_list = o.list(events.len());
                    for (j, &&(_, subtype, code)) in events.iter().enumerate() {
                        o.point(event_list, j);
                        o.u32(subtype);
                        let actions = o.list(1);
                        o.point(actions, 0);
                        // A "code" action
                        o.u32(1); // library
                        o.u32(603); // action
                        o.u32(7); // kind: code
                        o.bool(false); // may be relative
                        o.bool(false); // is a question
                        o.bool(true); // has "applies to"
                        o.u32(2); // runs code
                        o.string(&mut strings, "");
                        o.i32(code as i32);
                        o.u32(1); // argument count
                        o.i32(-1); // applies to self
                        o.bool(false); // relative
                        o.bool(false); // not
                        o.u32(0);
                    }
                }
            }
        });

        out.chunk(b"ROOM", |o| {
            let list = o.list(self.rooms.len());
            for (i, room) in self.rooms.iter().enumerate() {
                o.point(list, i);
                o.string(&mut strings, &room.name);
                o.string(&mut strings, "");
                o.u32(room.width);
                o.u32(room.height);
                o.u32(room.speed);
                o.bool(room.persistent);
                o.u32(room.colour);
                o.bool(true); // show the colour
                o.i32(room.creation_code);
                o.u32(if room.view.is_some() { 3 } else { 2 }); // flags: 1 for views
                let lists_at = o.pos();
                for _ in 0..4 {
                    o.u32(0); // backgrounds, views, instances, tiles: filled in below
                }
                // Physics world, unused: the values of a new room
                o.bool(false);
                o.u32(0);
                o.u32(0);
                o.u32(1024);
                o.u32(768);
                o.f32(0.0);
                o.f32(10.0);
                o.f32(0.1);

                let here = o.pos() as u32;
                o.put_u32(lists_at, here);
                let backgrounds = o.list(8);
                for b in 0..8 {
                    o.point(backgrounds, b);
                    o.bool(false); // visible
                    o.bool(false); // foreground
                    o.i32(-1);
                    o.i32(0);
                    o.i32(0);
                    o.bool(true);
                    o.bool(true);
                    o.i32(0);
                    o.i32(0);
                    o.bool(false);
                }
                let here = o.pos() as u32;
                o.put_u32(lists_at + 4, here);
                let views = o.list(8);
                for v in 0..8 {
                    o.point(views, v);
                    o.bool(v == 0 && room.view.is_some());
                    let (width, height) = room.view.unwrap_or((room.width as i32, room.height as i32));
                    for value in [0, 0, width, height, 0, 0, width, height] {
                        o.i32(value);
                    }
                    o.u32(32);
                    o.u32(32);
                    o.i32(-1);
                    o.i32(-1);
                    o.i32(-1);
                }
                let here = o.pos() as u32;
                o.put_u32(lists_at + 8, here);
                let instances = o.list(room.instances.len());
                for (k, inst) in room.instances.iter().enumerate() {
                    o.point(instances, k);
                    o.i32(inst.x);
                    o.i32(inst.y);
                    o.i32(inst.object);
                    o.u32(inst.id);
                    o.i32(inst.creation_code);
                    o.f32(1.0);
                    o.f32(1.0);
                    o.u32(0xffff_ffff);
                    o.f32(0.0);
                    o.i32(-1); // pre-create code
                }
                let here = o.pos() as u32;
                o.put_u32(lists_at + 12, here);
                o.u32(0); // tiles
            }
        });
        out.chunk(b"DAFL", |_| ());

        let mut item_at = Vec::new();
        out.chunk(b"TPAG", |o| {
            let list = o.list(self.texture_items.len());
            for (i, t) in self.texture_items.iter().enumerate() {
                o.point(list, i);
                item_at.push(o.pos() as u32);
                for v in t.source.iter().chain(&t.target).chain(&t.bound) {
                    o.u16(*v);
                }
                o.u16(t.page);
            }
        });
        for (at, item) in item_refs {
            out.put_u32(at, item_at[item]);
        }

        // Code: every piece's bytecode, then the records that say where each is
        let mut code_at = Vec::new();
        out.chunk(b"CODE", |o| {
            let list = o.list(self.code.len());
            for code in &self.code {
                code_at.push(o.pos());
                for &w in &code.words {
                    o.u32(w);
                }
            }
            for (i, code) in self.code.iter().enumerate() {
                o.point(list, i);
                o.string(&mut strings, &code.name);
                o.u32(code.words.len() as u32 * 4);
                o.u16(1 + code.locals.len() as u16);
                o.u16(0);
                let relative = code_at[i] as i64 - o.pos() as i64;
                o.i32(relative as i32);
                o.u32(0);
            }
        });

        // References: each one holds the distance to the next one to the same thing, and the last the name's index
        // in the string table. The variable and function records point to the first.
        let mut var_uses: Vec<Vec<usize>> = vec![Vec::new(); self.variables.len()];
        let mut func_uses: Vec<Vec<usize>> = vec![Vec::new(); self.functions.len()];
        for (c, code) in self.code.iter().enumerate() {
            for &(word, var) in &code.var_refs {
                var_uses[var].push(code_at[c] + word * 4);
            }
            for &(word, func) in &code.func_refs {
                func_uses[func].push(code_at[c] + word * 4);
            }
        }
        let mut chain = |o: &mut Out, uses: &mut Vec<usize>, name: &str, keep_access: bool| -> i32 {
            uses.sort_unstable();
            let name_id = strings.id(name);
            for (k, &at) in uses.iter().enumerate() {
                let old = u32::from_le_bytes(o.data[at + 4..at + 8].try_into().unwrap());
                let access = if keep_access { old & 0xF800_0000 } else { 0 };
                let link = match uses.get(k + 1) {
                    Some(&next) => (next - at) as u32,
                    None => name_id,
                };
                o.put_u32(at + 4, access | link);
            }
            uses.first().map_or(-1, |&at| at as i32)
        };
        let mut var_first = Vec::new();
        for (v, var) in self.variables.iter().enumerate() {
            var_first.push(chain(&mut out, &mut var_uses[v], &var.name, true));
        }
        let mut func_first = Vec::new();
        for (f, name) in self.functions.iter().enumerate() {
            func_first.push(chain(&mut out, &mut func_uses[f], name, false));
        }
        out.chunk(b"VARI", |o| {
            let max_locals = self.code.iter().map(|c| 1 + c.locals.len() as u32).max().unwrap_or(1);
            o.u32(self.variable_slots);
            o.u32(self.variable_slots);
            o.u32(max_locals);
            for (v, var) in self.variables.iter().enumerate() {
                o.string(&mut strings, &var.name);
                o.i32(var.instance_type);
                o.i32(var.id);
                o.u32(var_uses[v].len() as u32);
                o.i32(var_first[v]);
            }
        });
        out.chunk(b"FUNC", |o| {
            o.u32(self.functions.len() as u32);
            for (f, name) in self.functions.iter().enumerate() {
                o.string(&mut strings, name);
                o.u32(func_uses[f].len() as u32);
                o.i32(func_first[f]);
            }
            o.u32(self.code.len() as u32);
            for code in &self.code {
                o.u32(1 + code.locals.len() as u32);
                o.string(&mut strings, &code.name);
                o.u32(0);
                o.string(&mut strings, "arguments");
                for (i, local) in code.locals.iter().enumerate() {
                    o.u32(1 + i as u32);
                    o.string(&mut strings, local);
                }
            }
        });

        // The strings: their texts, and every pointer to them
        let mut text_at = Vec::new();
        out.chunk(b"STRG", |o| {
            let list = o.list(strings.list.len());
            for (i, s) in strings.list.iter().enumerate() {
                o.point(list, i);
                o.u32(s.len() as u32);
                text_at.push(o.pos() as u32);
                o.bytes(s.as_bytes());
                o.u8(0);
            }
        });
        for &(at, id) in &out.string_refs.clone() {
            out.put_u32(at, text_at[id as usize]);
        }

        out.chunk(b"TXTR", |o| {
            let list = o.list(self.textures.len());
            let mut entries = Vec::new();
            for i in 0..self.textures.len() {
                o.point(list, i);
                o.u32(0);
                entries.push(o.pos());
                o.u32(0);
            }
            for (i, png) in self.textures.iter().enumerate() {
                o.align(128);
                let here = o.pos() as u32;
                o.put_u32(entries[i], here);
                o.bytes(png);
            }
        });
        out.chunk(b"AUDO", |o| {
            let list = o.list(self.audio.len());
            for (i, data) in self.audio.iter().enumerate() {
                o.align(4);
                o.point(list, i);
                o.u32(data.len() as u32);
                o.bytes(data);
            }
        });

        let len = (out.pos() - 8) as u32;
        out.put_u32(4, len);
        out.data
    }
}
