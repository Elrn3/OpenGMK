//! GameMaker: Studio 1.4 games (IWannaOpen).
//!
//! Their data file is read by the gmsdata crate and turned into the same assets a GM8 game has, so the rest of
//! OpenGMK can run them: sprite frames, backgrounds and fonts are cut out of the texture pages, and rooms, objects and
//! paths map across directly. After the game is launched, `attach` points objects' events, timelines' moments, scripts
//! and creation code at the game's bytecode, which vm.rs runs.

pub mod actions;
pub mod audio;
pub mod buffer;
pub mod random;
pub mod maths;
pub mod strings;

pub mod collision;
pub mod colours;
pub mod ds;
pub mod ini;
pub mod formats;
pub mod shaders;
pub mod shapes;
pub mod web;
pub mod kernel;
pub mod vm;

use crate::{action::Tree, game::Game, gml::runtime::Instruction};
use gm8exe::{
    asset::{
        font::Font,
        path::{ConnectionKind, Path, Point},
        room::{self, Room},
        sound::{Sound, SoundFX, SoundKind},
        sprite::{CollisionMap, Frame, Sprite},
        Background, Object, PascalString, Script, Timeline,
    },
    settings::{GameHelpDialog, Settings},
    GameAssets, GameVersion,
};
use gmsdata::{GmsData, TextureItem};
use std::{cell::RefCell, collections::HashMap, rc::Rc};

/// Finds the data of a GameMaker: Studio game for the exe at `path`, whose contents are `exe`: the "data.win" next to
/// it, or data built into the exe. Returns None for anything else, such as a GM8 game.
pub fn find_data(path: &std::path::Path, exe: &[u8]) -> Option<Vec<u8>> {
    if let Some(dir) = path.parent() {
        if let Ok(data) = std::fs::read(dir.join("data.win")) {
            if data.starts_with(b"FORM") {
                return Some(data)
            }
        }
    }
    let at = gmsdata::find_in_exe(exe)?;
    let len = u32::from_le_bytes([exe[at + 4], exe[at + 5], exe[at + 6], exe[at + 7]]) as usize;
    Some(exe[at..at + 8 + len].to_vec())
}

/// What can be done with a GameMaker: Studio game, for game lists (see `support`)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Support {
    /// It runs
    Plays,
    /// Built with YYC: its code was compiled into the exe instead of being bytecode. That's for pc.rs.
    Yyc,
    /// Made with GameMaker Studio 2 or later, which isn't supported yet
    Newer,
    /// Made with an early version of GameMaker: Studio, whose bytecode isn't supported
    Older,
}

/// Looks at the data of the GameMaker: Studio game whose exe is at `path`, without reading much of it: at data.win
/// next to the exe, or in the exe itself. None if it isn't such a game.
pub fn summary(path: &std::path::Path, exe: &[u8]) -> Option<gmsdata::Summary> {
    path.parent()
        .and_then(|dir| std::fs::File::open(dir.join("data.win")).ok())
        .and_then(|file| gmsdata::summarize(&mut std::io::BufReader::new(file)))
        .or_else(|| {
            let at = gmsdata::find_in_exe(exe)?;
            let mut exe = std::io::Cursor::new(exe);
            exe.set_position(at as u64);
            gmsdata::summarize(&mut exe)
        })
}

/// Whether the exe at `path` is a GameMaker: Studio game, and if so whether this can run it
pub fn support(path: &std::path::Path, exe: &[u8]) -> Option<Support> {
    let summary = summary(path, exe)?;
    Some(match summary.bytecode_version {
        v if v > 16 || !summary.has_code && summary.major > 1 => Support::Newer,
        _ if !summary.has_code => Support::Yyc,
        15..=16 => Support::Plays,
        _ => Support::Older,
    })
}

/// Whether the exe at `path` is a GameMaker: Studio game this can run
pub fn is_game(path: &std::path::Path, exe: &[u8]) -> bool {
    support(path, exe) == Some(Support::Plays)
}

/// Reads a GameMaker: Studio game's data and turns it into assets OpenGMK can run
pub fn load(raw: Vec<u8>) -> Result<(GameAssets, GmsData), String> {
    let data = GmsData::parse(raw).map_err(|e| format!("failed to read the game's data: {}", e))?;
    if data.yyc {
        // Its code is in the exe. Those for a 32-bit x86 processor are played by pc.rs.
        return Err("this game was built with YYC for a processor that isn't supported".into())
    }
    let assets = to_assets(&data)?;
    Ok((assets, data))
}

/// Sets a launched game up to run its code: each object event, script and creation code becomes one instruction that
/// runs the bytecode (see vm.rs). `shapes` are the pictures of its particle shapes (see shapes.rs). Call before the game
/// starts running.
pub fn attach(game: &mut Game, data: GmsData, shapes: Option<Vec<Vec<u8>>>) -> Result<(), String> {
    match shapes {
        Some(shapes) => {
            let (size, centre) = (shapes::SIZE as i32, shapes::SIZE as i32 / 2);
            for (i, rgba) in shapes.into_iter().enumerate() {
                let picture = game.renderer.upload_sprite(rgba.into_boxed_slice(), size, size, centre, centre)?;
                game.particles.set_shape(i, picture);
            }
        },
        None => eprintln!("[gms] the exe has no pictures of particle shapes: GameMaker 8's are used"),
    }
    let code_count = data.code.len();
    let code = |index: i32| -> Option<Rc<[Instruction]>> {
        usize::try_from(index).ok().filter(|&code| code < code_count).map(|code| Rc::from([Instruction::Gms { code }]))
    };

    // An event is a list of actions, each a piece of code. Events without any are kept too: an empty Draw event means
    // the instance isn't drawn.
    for (object, gms_object) in game.assets.objects.iter_mut().zip(&data.objects) {
        if let (Some(object), Some(gms_object)) = (object, gms_object) {
            for (events, gms_events) in object.events.iter_mut().zip(&gms_object.events) {
                for event in gms_events {
                    let mut tree = Tree::default();
                    for action in &event.actions {
                        tree.push_code(code(action.code).unwrap_or_else(|| Rc::from([])));
                    }
                    events.insert(event.subtype, Rc::new(RefCell::new(tree)));
                }
            }
        }
    }
    for (timeline, gms_timeline) in game.assets.timelines.iter_mut().zip(&data.timelines) {
        if let (Some(timeline), Some(gms_timeline)) = (timeline, gms_timeline) {
            let mut moments = timeline.moments.borrow_mut();
            moments.clear();
            for (step, actions) in &gms_timeline.moments {
                let mut tree = Tree::default();
                for action in actions {
                    tree.push_code(code(action.code).unwrap_or_else(|| Rc::from([])));
                }
                moments.insert(*step as i32, Rc::new(RefCell::new(tree)));
            }
        }
    }
    for (script, gms_script) in game.assets.scripts.iter_mut().zip(&data.scripts) {
        if let (Some(script), Some(gms_script)) = (script, gms_script) {
            if let Some(code) = code(gms_script.code) {
                script.compiled = code;
            }
        }
    }
    let mut pre_creation_code = 0;
    for (room, gms_room) in game.assets.rooms.iter_mut().zip(&data.rooms) {
        if let (Some(room), Some(gms_room)) = (room, gms_room) {
            if let Some(code) = code(gms_room.creation_code) {
                room.creation_code = Ok(code);
            }
            let by_id: HashMap<i32, i32> = gms_room.instances.iter().map(|i| (i.id as i32, i.creation_code)).collect();
            for instance in &mut room.instances {
                if let Some(code) = by_id.get(&instance.id).and_then(|&c| code(c)) {
                    instance.creation = Ok(code);
                }
            }
            pre_creation_code += gms_room.instances.iter().filter(|i| i.pre_create_code >= 0).count();
        }
    }
    if pre_creation_code > 0 {
        eprintln!("[gms] {} instances have pre-creation code, which isn't run yet", pre_creation_code);
    }
    if !data.global_scripts.is_empty() {
        eprintln!("[gms] the game has global scripts, which aren't run yet");
    }
    game.refresh_event_holders();

    // Sprites whose masks are precise: the others collide with their bounding box (see game.rs)
    let precise_sprites: Vec<bool> =
        data.sprites.iter().map(|s| s.as_ref().map_or(false, |s| s.collision_kind == 1 && !s.masks.is_empty())).collect();
    let program = vm::Program::new(data);
    let (functions, variables) = program.unsupported();
    if !functions.is_empty() {
        eprintln!("[gms] functions not supported yet: {}", functions.join(", "));
    }
    if !variables.is_empty() {
        eprintln!("[gms] built-in variables not supported yet: {}", variables.join(", "));
    }
    // GameMaker: Studio's random numbers come from its own generator, whose seed is 0 when the game starts
    game.rand = crate::gml::rand::Random::gms(0);
    // and keeps instance values as 32-bit floats (see instance.rs)
    crate::instance::GMS_FLOATS.store(true, std::sync::atomic::Ordering::Relaxed);
    // and its keys work a little differently (see input.rs)
    game.input.gms = true;
    // and it draws without GameMaker 8's half pixel (see render/opengl.rs)
    game.renderer.set_studio(true);
    let audio = audio::Audio::new(game.audio.output());
    game.gms = Some(Box::new(vm::Runner::new(program, audio)));
    // and pairs its objects for collisions in its own way (see game.rs)
    game.refresh_event_holders();
    if let Some(runner) = game.gms.as_mut() {
        runner.state.precise_sprites = precise_sprites;
    }
    Ok(())
}

fn pstr(s: &str) -> PascalString {
    PascalString(s.as_bytes().into())
}

/// Cuts every texture item that's used out of the texture pages, one page at a time so that only one decoded page is
/// in memory at once. Also returns how many times each item is used.
fn cut_textures(data: &GmsData) -> Result<(HashMap<usize, Box<[u8]>>, HashMap<usize, usize>), String> {
    let mut uses: HashMap<usize, usize> = HashMap::new();
    let all_uses = data
        .sprites
        .iter()
        .flatten()
        .flat_map(|s| s.frames.iter().flatten().copied())
        .chain(data.backgrounds.iter().flatten().filter_map(|b| b.texture))
        .chain(data.fonts.iter().flatten().filter_map(|f| f.texture));
    for i in all_uses {
        *uses.entry(i).or_default() += 1;
    }
    let used: Vec<usize> = uses.keys().copied().collect();

    let mut by_page: HashMap<u16, Vec<usize>> = HashMap::new();
    for &i in &used {
        let item = data.texture_items.get(i).ok_or_else(|| format!("texture item {} doesn't exist", i))?;
        by_page.entry(item.page).or_default().push(i);
    }
    let mut pages: Vec<_> = by_page.into_iter().collect();
    pages.sort_unstable_by_key(|(page, _)| *page);

    let mut images = HashMap::with_capacity(used.len());
    for (page, items) in pages {
        let png = data.texture_png(page.into()).ok_or_else(|| format!("texture page {} doesn't exist", page))?;
        let image = image::load_from_memory_with_format(png, image::ImageFormat::Png)
            .map_err(|e| format!("texture page {} can't be decoded: {}", page, e))?
            .into_rgba8();
        for i in items {
            images.insert(i, cut(&image, &data.texture_items[i]));
        }
    }
    Ok((images, uses))
}

/// The image a texture item holds, at its full size: the part on the page goes where the item says, and the rest
/// (edges that were trimmed off) is transparent. Pixels are BGRA, as in GM8.
fn cut(page: &image::RgbaImage, item: &TextureItem) -> Box<[u8]> {
    let (bound_w, bound_h) = (usize::from(item.bound_w), usize::from(item.bound_h));
    let mut out = vec![0u8; bound_w * bound_h * 4];
    let (page_w, page_h) = (page.width() as usize, page.height() as usize);
    let page = page.as_raw();
    let (source_w, source_h) = (usize::from(item.source_w).max(1), usize::from(item.source_h).max(1));
    let (target_w, target_h) = (usize::from(item.target_w), usize::from(item.target_h));
    for ty in 0..target_h {
        let dy = usize::from(item.target_y) + ty;
        let sy = usize::from(item.source_y) + ty * source_h / target_h.max(1);
        if dy >= bound_h || sy >= page_h {
            continue
        }
        for tx in 0..target_w {
            let dx = usize::from(item.target_x) + tx;
            let sx = usize::from(item.source_x) + tx * source_w / target_w.max(1);
            if dx >= bound_w || sx >= page_w {
                continue
            }
            let from = (sy * page_w + sx) * 4;
            let to = (dy * bound_w + dx) * 4;
            // GM8 images (and so OpenGMK) keep pixels as BGRA
            out[to..to + 4].copy_from_slice(&[page[from + 2], page[from + 1], page[from], page[from + 3]]);
        }
    }
    out.into_boxed_slice()
}

/// An image `from` pixels in size, cropped or padded with transparency to `to` pixels. Sprites' texture items are as
/// big as the sprite, so this only copies if a game has one that isn't.
fn fit(image: Box<[u8]>, from: (usize, usize), to: (usize, usize)) -> Box<[u8]> {
    if from == to && image.len() == to.0 * to.1 * 4 {
        return image
    }
    let mut out = vec![0u8; to.0 * to.1 * 4];
    let row = from.0.min(to.0) * 4;
    for y in 0..from.1.min(to.1) {
        if let Some(line) = image.get(y * from.0 * 4..y * from.0 * 4 + row) {
            out[y * to.0 * 4..y * to.0 * 4 + row].copy_from_slice(line);
        }
    }
    out.into_boxed_slice()
}

fn to_assets(data: &GmsData) -> Result<GameAssets, String> {
    let (mut images, mut uses) = cut_textures(data)?;
    let mut image = |i: usize| -> Box<[u8]> {
        // Items can be shared (identical frames are kept once); hand out copies for all but the last use
        let left = uses.get_mut(&i).map_or(0, |n| {
            *n = n.saturating_sub(1);
            *n
        });
        if left == 0 { images.remove(&i) } else { images.get(&i).cloned() }.unwrap_or_default()
    };

    let sprites = data
        .sprites
        .iter()
        .map(|s| {
            s.as_ref().map(|s| {
                let frames: Vec<Frame> = s
                    .frames
                    .iter()
                    .map(|f| match f {
                        Some(i) => {
                            let item = &data.texture_items[*i];
                            Frame {
                                width: s.width,
                                height: s.height,
                                data: fit(
                                    image(*i),
                                    (item.bound_w.into(), item.bound_h.into()),
                                    (s.width as usize, s.height as usize),
                                ),
                            }
                        },
                        None => Frame {
                            width: s.width,
                            height: s.height,
                            data: vec![0; s.width as usize * s.height as usize * 4].into(),
                        },
                    })
                    .collect();
                let (colliders, per_frame_colliders) = colliders(s);
                Box::new(Sprite {
                    name: pstr(&s.name),
                    origin_x: s.origin_x,
                    origin_y: s.origin_y,
                    frames,
                    colliders,
                    per_frame_colliders,
                })
            })
        })
        .collect();

    let backgrounds = data
        .backgrounds
        .iter()
        .map(|b| {
            b.as_ref().map(|b| {
                let item = b.texture.map(|i| data.texture_items[i]);
                Box::new(Background {
                    name: pstr(&b.name),
                    width: item.map_or(0, |t| t.bound_w.into()),
                    height: item.map_or(0, |t| t.bound_h.into()),
                    data: b.texture.map(&mut image),
                })
            })
        })
        .collect();

    let fonts = data
        .fonts
        .iter()
        .map(|f| f.as_ref().map(|f| Box::new(font(f, data, &mut image))))
        .collect();

    let paths = data
        .paths
        .iter()
        .map(|p| {
            p.as_ref().map(|p| {
                Box::new(Path {
                    name: pstr(&p.name),
                    connection: if p.smooth { ConnectionKind::SmoothCurve } else { ConnectionKind::StraightLine },
                    precision: p.precision,
                    closed: p.closed,
                    points: p
                        .points
                        .iter()
                        .map(|pt| Point { x: pt.x.into(), y: pt.y.into(), speed: pt.speed.into() })
                        .collect(),
                })
            })
        })
        .collect();

    // Code isn't converted: scripts are kept for their names (they're also constants)
    let scripts = data
        .scripts
        .iter()
        .map(|s| s.as_ref().map(|s| Box::new(Script { name: pstr(&s.name), source: PascalString(Box::new([])) })))
        .collect();

    // Timelines too: their moments get their code in attach
    let timelines = data
        .timelines
        .iter()
        .map(|t| {
            t.as_ref().map(|t| {
                let moments = t.moments.iter().map(|(step, _)| (*step, Vec::new())).collect();
                Box::new(Timeline { name: pstr(&t.name), moments })
            })
        })
        .collect();

    // Sounds are played by GameMaker: Studio's own audio functions, which will have their own handling
    let sounds = data
        .sounds
        .iter()
        .map(|s| {
            s.as_ref().map(|s| {
                Box::new(Sound {
                    name: pstr(&s.name),
                    source: pstr(&s.file),
                    extension: pstr(&s.kind),
                    data: None,
                    kind: SoundKind::Normal,
                    volume: s.volume.into(),
                    pan: 0.0,
                    preload: true,
                    fx: SoundFX { chorus: false, echo: false, flanger: false, gargle: false, reverb: false },
                })
            })
        })
        .collect();

    let objects = data
        .objects
        .iter()
        .map(|o| {
            o.as_ref().map(|o| {
                Box::new(Object {
                    name: pstr(&o.name),
                    sprite_index: o.sprite,
                    solid: o.solid,
                    visible: o.visible,
                    depth: o.depth,
                    persistent: o.persistent,
                    parent_index: o.parent,
                    mask_index: o.mask,
                    events: (0..12).map(|_| Vec::new()).collect(),
                })
            })
        })
        .collect();

    let rooms = data.rooms.iter().map(|r| r.as_ref().map(|r| Box::new(room(r)))).collect();

    let info = data.general.info;
    let settings = Settings {
        fullscreen: info & gmsdata::info::FULLSCREEN != 0,
        // GM8's "keep aspect ratio" is -1, and full scale is 0
        scaling: if info & gmsdata::info::KEEP_ASPECT != 0 { -1 } else { 0 },
        interpolate_pixels: info & gmsdata::info::INTERPOLATE != 0,
        clear_colour: 0,
        allow_resize: info & gmsdata::info::SIZEABLE != 0,
        window_on_top: false,
        dont_draw_border: false,
        dont_show_buttons: false,
        display_cursor: info & gmsdata::info::SHOW_CURSOR != 0,
        freeze_on_lose_focus: false,
        disable_screensaver: true,
        force_cpu_render: false,
        set_resolution: false,
        colour_depth: 0,
        resolution: 0,
        frequency: 0,
        vsync: false,
        // GameMaker: Studio games don't end on Esc or have GM8's function keys
        esc_close_game: false,
        treat_close_as_esc: false,
        f1_help_menu: false,
        f4_fullscreen_toggle: false,
        f5_save_f6_load: false,
        f9_screenshot: false,
        priority: 0,
        custom_load_image: None,
        transparent: false,
        translucency: 255,
        loading_bar: 0,
        backdata: None,
        frontdata: None,
        scale_progress_bar: false,
        show_error_messages: true,
        log_errors: false,
        always_abort: false,
        zero_uninitialized_vars: false,
        error_on_uninitialized_args: true,
        // GameMaker: Studio runs an instance's Create event before its creation code in the room, so the code can
        // change what the Create event set
        swap_creation_events: true,
    };

    Ok(GameAssets {
        triggers: Vec::new(),
        constants: Vec::new(),
        extensions: Vec::new(),
        sprites,
        sounds,
        backgrounds,
        paths,
        scripts,
        fonts,
        timelines,
        objects,
        rooms,
        included_files: Vec::new(),
        // GameMaker: Studio's strings are UTF-8, as in GM8.1
        version: GameVersion::GameMaker8_1,
        is_gm82: false,
        dx_dll: Vec::new(),
        ico_file_raw: None,
        help_dialog: GameHelpDialog {
            bg_colour: 0xFFFFFF.into(),
            new_window: false,
            caption: pstr(""),
            left: 0,
            top: 0,
            width: 0,
            height: 0,
            border: true,
            resizable: false,
            window_on_top: false,
            freeze_game: false,
            info: pstr(""),
        },
        last_instance_id: data.general.last_object as i32,
        last_tile_id: data.general.last_tile as i32,
        library_init_strings: Vec::new(),
        room_order: data.general.room_order.clone(),
        settings,
        game_id: data.general.game_id,
        guid: [0; 4],
    })
}

/// A sprite's collision masks. Precise sprites have their masks; other kinds collide with their bounding box.
fn colliders(s: &gmsdata::Sprite) -> (Vec<CollisionMap>, bool) {
    let (w, h) = (s.width.max(1), s.height.max(1));
    let left = s.bbox_left.clamp(0, w as i32 - 1) as u32;
    let right = s.bbox_right.clamp(left as i32, w as i32 - 1) as u32;
    let top = s.bbox_top.clamp(0, h as i32 - 1) as u32;
    let bottom = s.bbox_bottom.clamp(top as i32, h as i32 - 1) as u32;
    let stride = (w as usize + 7) / 8;
    let map = |data: Box<[bool]>| CollisionMap {
        width: w,
        height: h,
        bbox_left: left,
        bbox_right: right,
        bbox_top: top,
        bbox_bottom: bottom,
        data,
    };
    if s.collision_kind == 1 && !s.masks.is_empty() {
        let maps: Vec<_> = s
            .masks
            .iter()
            .map(|mask| {
                let data = (0..h as usize)
                    .flat_map(|y| {
                        (0..w as usize).map(move |x| {
                            mask.get(y * stride + x / 8).map_or(false, |byte| byte & (0x80 >> (x % 8)) != 0)
                        })
                    })
                    .collect();
                map(data)
            })
            .collect();
        let per_frame = maps.len() > 1;
        (maps, per_frame)
    } else {
        let data = (0..h)
            .flat_map(|y| (0..w).map(move |x| x >= left && x <= right && y >= top && y <= bottom))
            .collect();
        (vec![map(data)], false)
    }
}

/// A font in GM8's form: an alpha map of the glyphs, and each character's position, size, offset and advance
fn font(f: &gmsdata::Font, data: &GmsData, image: &mut impl FnMut(usize) -> Box<[u8]>) -> Font {
    let item = f.texture.map(|i| data.texture_items[i]);
    let (map_width, map_height) = item.map_or((0, 0), |t| (u32::from(t.bound_w), u32::from(t.bound_h)));
    let rgba = f.texture.map(&mut *image).unwrap_or_default();
    let pixel_map: Box<[u8]> = rgba.chunks_exact(4).map(|p| p[3]).collect();
    let mut dmap = Box::new([0u32; 0x600]);
    let (mut first, mut last) = (u32::MAX, 0);
    for glyph in &f.glyphs {
        let c = u32::from(glyph.character);
        if c >= 256 {
            continue
        }
        let at = c as usize * 6;
        dmap[at] = glyph.x.into();
        dmap[at + 1] = glyph.y.into();
        dmap[at + 2] = glyph.w.into();
        dmap[at + 3] = glyph.h.into();
        // OpenGMK moves the cursor by the fifth value and draws the glyph the sixth value right of it (font.rs in gm8exe
        // describes them the other way round)
        dmap[at + 4] = glyph.shift as i32 as u32;
        dmap[at + 5] = glyph.offset as i32 as u32;
        first = first.min(c);
        last = last.max(c);
    }
    if first > last {
        first = 0;
        last = 0;
    }
    Font {
        name: pstr(&f.name),
        sys_name: pstr(&f.display_name),
        size: f.size,
        bold: f.bold,
        italic: f.italic,
        range_start: first,
        range_end: last,
        charset: f.charset.into(),
        aa_level: f.antialias.into(),
        dmap,
        map_width,
        map_height,
        pixel_map,
    }
}

fn room(r: &gmsdata::Room) -> Room {
    Room {
        name: pstr(&r.name),
        caption: pstr(&r.caption),
        width: r.width,
        height: r.height,
        speed: r.speed,
        persistent: r.persistent,
        bg_colour: r.colour.into(),
        clear_screen: r.show_colour,
        clear_region: true,
        creation_code: PascalString(Box::new([])),
        backgrounds: r
            .backgrounds
            .iter()
            .map(|b| room::Background {
                visible_on_start: b.visible,
                is_foreground: b.foreground,
                source_bg: b.background,
                xoffset: b.x,
                yoffset: b.y,
                tile_horz: b.tile_x,
                tile_vert: b.tile_y,
                hspeed: b.hspeed,
                vspeed: b.vspeed,
                stretch: b.stretch,
            })
            .collect(),
        views_enabled: r.flags & 1 != 0,
        views: r
            .views
            .iter()
            .map(|v| room::View {
                visible: v.visible,
                source_x: v.view_x,
                source_y: v.view_y,
                source_w: v.view_w.max(0) as u32,
                source_h: v.view_h.max(0) as u32,
                port_x: v.port_x,
                port_y: v.port_y,
                port_w: v.port_w.max(0) as u32,
                port_h: v.port_h.max(0) as u32,
                following: room::ViewFollowData {
                    hborder: v.border_x as i32,
                    vborder: v.border_y as i32,
                    hspeed: v.speed_x,
                    vspeed: v.speed_y,
                    target: v.follow,
                },
            })
            .collect(),
        instances: r
            .instances
            .iter()
            .map(|i| room::Instance {
                x: i.x,
                y: i.y,
                object: i.object,
                id: i.id as i32,
                creation_code: PascalString(Box::new([])),
                xscale: i.scale_x.into(),
                yscale: i.scale_y.into(),
                blend: i.colour,
                angle: i.angle.into(),
            })
            .collect(),
        tiles: r
            .tiles
            .iter()
            .map(|t| room::Tile {
                x: t.x,
                y: t.y,
                source_bg: t.background,
                tile_x: t.source_x,
                tile_y: t.source_y,
                width: t.width,
                height: t.height,
                depth: t.depth,
                id: t.id as i32,
                xscale: t.scale_x.into(),
                yscale: t.scale_y.into(),
                blend: t.colour,
            })
            .collect(),
        uses_810_features: true,
        uses_811_features: true,
    }
}
