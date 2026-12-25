//! Turns a test definition into a game. The definition is plain text: lines starting with `@` say what comes next,
//! and the lines after them are its code (or a sprite's pixels).
//!
//! ```text
//! @sprite NAME WIDTH HEIGHT ORIGIN_X ORIGIN_Y [precise]   then rows of '#' (white), '.' (see-through) and letters for
//!                       other colours (see `pixel_colour`), frames split by "---"
//! @sound NAME SECONDS
//! @script NAME
//! @object NAME [depth=N] [sprite=NAME] [parent=NAME] [persistent] [solid] [invisible]
//! @event EVENT          code for the last object; EVENT is create, step, step_begin, alarm0, collision:OBJ, ...
//! @room NAME [width=N] [height=N] [speed=N] [persistent] [view_width=N view_height=N]   the last two make it use views
//! @code                 the last room's creation code
//! @inst OBJECT X Y      an instance in the last room; the code after it is its creation code
//! ```

use crate::{
    compile::{compile, Names, Tables},
    media,
    write::{self, Game, Strings},
};
use std::collections::HashMap;

struct SpriteDef {
    name: String,
    width: u32,
    height: u32,
    origin: (i32, i32),
    precise: bool,
    frames: Vec<Vec<String>>,
}

struct ObjectDef {
    name: String,
    options: HashMap<String, String>,
    events: Vec<(String, String)>,
}

struct InstDef {
    object: String,
    x: i32,
    y: i32,
    code: String,
}

struct RoomDef {
    name: String,
    options: HashMap<String, String>,
    code: String,
    instances: Vec<InstDef>,
}

enum Target {
    None,
    Sprite,
    Script,
    Event,
    RoomCode,
    Inst,
}

fn options(words: &[&str]) -> HashMap<String, String> {
    words
        .iter()
        .map(|w| match w.split_once('=') {
            Some((k, v)) => (k.to_string(), v.to_string()),
            None => (w.to_string(), String::new()),
        })
        .collect()
}

fn number<T: std::str::FromStr>(s: &str, what: &str) -> Result<T, String> {
    s.parse().map_err(|_| format!("{} isn't a number: {}", what, s))
}

/// GameMaker's built-in constants that the tests use
fn constants() -> HashMap<String, f64> {
    let mut c: HashMap<String, f64> = [
        ("self", -1.0),
        ("other", -2.0),
        ("all", -3.0),
        ("noone", -4.0),
        ("pi", std::f64::consts::PI),
        ("c_white", 16777215.0),
        ("c_black", 0.0),
        ("c_red", 255.0),
        ("c_lime", 65280.0),
        ("c_blue", 16711680.0),
        ("c_yellow", 65535.0),
        ("vk_nokey", 0.0),
        ("vk_anykey", 1.0),
        ("vk_enter", 13.0),
        ("vk_shift", 16.0),
        ("vk_space", 32.0),
        ("vk_left", 37.0),
        ("vk_up", 38.0),
        ("vk_right", 39.0),
        ("vk_down", 40.0),
        ("vk_f2", 113.0),
        ("ev_create", 0.0),
        ("ev_destroy", 1.0),
        ("ev_alarm", 2.0),
        ("ev_step", 3.0),
        ("ev_collision", 4.0),
        ("ev_other", 7.0),
        ("ev_draw", 8.0),
        ("ev_step_normal", 0.0),
        ("ev_step_begin", 1.0),
        ("ev_step_end", 2.0),
        ("ev_user0", 10.0),
        ("ev_user1", 11.0),
        ("buffer_fixed", 0.0),
        ("buffer_grow", 1.0),
        ("buffer_u8", 1.0),
        ("buffer_s8", 2.0),
        ("buffer_u16", 3.0),
        ("buffer_s16", 4.0),
        ("buffer_u32", 5.0),
        ("buffer_s32", 6.0),
        ("buffer_f32", 8.0),
        ("buffer_f64", 9.0),
        ("buffer_bool", 10.0),
        ("buffer_string", 11.0),
        ("buffer_seek_start", 0.0),
        ("ds_type_map", 1.0),
        ("ds_type_list", 2.0),
    ]
    .iter()
    .map(|&(k, v)| (k.to_string(), v))
    .collect();
    for i in 0..16 {
        c.insert(format!("ev_user{}", i), 10.0 + i as f64);
    }
    c
}

/// An event's name in a definition: its type and subtype
fn event(name: &str, objects: &HashMap<String, i32>) -> Result<(u32, u32), String> {
    let simple = match name {
        "create" => Some((0, 0)),
        "destroy" => Some((1, 0)),
        "step" => Some((3, 0)),
        "step_begin" => Some((3, 1)),
        "step_end" => Some((3, 2)),
        "outside" => Some((7, 0)),
        "boundary" => Some((7, 1)),
        "game_start" => Some((7, 2)),
        "game_end" => Some((7, 3)),
        "room_start" => Some((7, 4)),
        "room_end" => Some((7, 5)),
        "animation_end" => Some((7, 7)),
        "path_end" => Some((7, 8)),
        "draw" => Some((8, 0)),
        "draw_gui" => Some((8, 64)),
        "draw_gui_end" => Some((8, 75)),
        "draw_begin" => Some((8, 72)),
        "draw_end" => Some((8, 73)),
        "draw_pre" => Some((8, 76)),
        "draw_post" => Some((8, 77)),
        _ => None,
    };
    if let Some(e) = simple {
        return Ok(e)
    }
    if let Some(n) = name.strip_prefix("alarm") {
        return Ok((2, number(n, "alarm")?))
    }
    if let Some(n) = name.strip_prefix("user") {
        return Ok((7, 10 + number::<u32>(n, "user event")?))
    }
    if let Some(obj) = name.strip_prefix("collision:") {
        return Ok((4, *objects.get(obj).ok_or(format!("no object {}", obj))? as u32))
    }
    if let Some(key) = name.strip_prefix("keypress:") {
        return Ok((9, number(key, "key")?))
    }
    if let Some(key) = name.strip_prefix("keyrelease:") {
        return Ok((10, number(key, "key")?))
    }
    if let Some(key) = name.strip_prefix("keyboard:") {
        return Ok((5, number(key, "key")?))
    }
    Err(format!("unknown event {}", name))
}

/// What a character in a sprite's rows stands for, or None if it isn't part of the mask
fn pixel_colour(c: char) -> Option<[u8; 4]> {
    let [r, g, b] = match c {
        '#' => [255, 255, 255],
        'r' => [255, 0, 0],
        'g' => [0, 255, 0],
        'b' => [0, 0, 255],
        'c' => [0, 255, 255],
        'm' => [255, 0, 255],
        'y' => [255, 255, 0],
        'k' => [0, 0, 0],
        'a' => [128, 128, 128],
        'o' => [255, 128, 0],
        'p' => [128, 0, 255],
        't' => [0, 128, 128],
        'n' => [128, 64, 0],
        'v' => [128, 255, 128],
        _ => return None,
    };
    Some([r, g, b, 255])
}

/// How many pixels around each frame on the texture page repeat its edge, as the IDE makes them
const PAGE_BORDER: u32 = 2;

const EVENT_NAMES: [&str; 13] = [
    "Create", "Destroy", "Alarm", "Step", "Collision", "Keyboard", "Mouse", "Other", "Draw", "KeyPress", "KeyRelease",
    "Trigger", "PreCreate",
];

pub fn build(source: &str, game_name: &str) -> Result<Vec<u8>, String> {
    let mut sprites: Vec<SpriteDef> = Vec::new();
    let mut sounds: Vec<(String, f64)> = Vec::new();
    let mut scripts: Vec<(String, String)> = Vec::new();
    let mut objects: Vec<ObjectDef> = Vec::new();
    let mut rooms: Vec<RoomDef> = Vec::new();
    let mut target = Target::None;

    for (n, line) in source.lines().enumerate() {
        let fail = |e: String| format!("line {}: {}", n + 1, e);
        if let Some(directive) = line.strip_prefix('@') {
            let words: Vec<&str> = directive.split_whitespace().collect();
            let arg = |i: usize| words.get(i).copied().ok_or_else(|| fail(format!("@{} needs more", words[0])));
            match words.first().copied() {
                Some("sprite") => {
                    sprites.push(SpriteDef {
                        name: arg(1)?.into(),
                        width: number(arg(2)?, "width").map_err(fail)?,
                        height: number(arg(3)?, "height").map_err(fail)?,
                        origin: (number(arg(4)?, "origin").map_err(fail)?, number(arg(5)?, "origin").map_err(fail)?),
                        precise: words.get(6) == Some(&"precise"),
                        frames: vec![Vec::new()],
                    });
                    target = Target::Sprite;
                },
                Some("sound") => {
                    sounds.push((arg(1)?.into(), number(arg(2)?, "length").map_err(fail)?));
                    target = Target::None;
                },
                Some("script") => {
                    scripts.push((arg(1)?.into(), String::new()));
                    target = Target::Script;
                },
                Some("object") => {
                    objects.push(ObjectDef { name: arg(1)?.into(), options: options(&words[2..]), events: Vec::new() });
                    target = Target::None;
                },
                Some("event") => {
                    let obj = objects.last_mut().ok_or_else(|| fail("@event before any @object".into()))?;
                    obj.events.push((arg(1)?.into(), String::new()));
                    target = Target::Event;
                },
                Some("room") => {
                    rooms.push(RoomDef {
                        name: arg(1)?.into(),
                        options: options(&words[2..]),
                        code: String::new(),
                        instances: Vec::new(),
                    });
                    target = Target::None;
                },
                Some("code") => {
                    rooms.last().ok_or_else(|| fail("@code before any @room".into()))?;
                    target = Target::RoomCode;
                },
                Some("inst") => {
                    let x = number(arg(2)?, "x").map_err(fail)?;
                    let y = number(arg(3)?, "y").map_err(fail)?;
                    let room = rooms.last_mut().ok_or_else(|| fail("@inst before any @room".into()))?;
                    room.instances.push(InstDef { object: arg(1)?.into(), x, y, code: String::new() });
                    target = Target::Inst;
                },
                _ => return Err(fail(format!("unknown directive @{}", directive))),
            }
            continue
        }
        let code_line = |s: &mut String| {
            s.push_str(line);
            s.push('\n');
        };
        match target {
            Target::None => {
                if !line.trim().is_empty() && !line.trim_start().starts_with("//") {
                    return Err(fail("text outside any @ section".into()))
                }
            },
            Target::Sprite => {
                let s = sprites.last_mut().unwrap();
                let row = line.trim();
                if row == "---" {
                    s.frames.push(Vec::new());
                } else if !row.is_empty() {
                    s.frames.last_mut().unwrap().push(row.into());
                }
            },
            Target::Script => code_line(&mut scripts.last_mut().unwrap().1),
            Target::Event => code_line(&mut objects.last_mut().unwrap().events.last_mut().unwrap().1),
            Target::RoomCode => code_line(&mut rooms.last_mut().unwrap().code),
            Target::Inst => code_line(&mut rooms.last_mut().unwrap().instances.last_mut().unwrap().code),
        }
    }

    // Names
    let mut names = Names::default();
    names.constants = constants();
    for (i, s) in sprites.iter().enumerate() {
        names.constants.insert(s.name.clone(), i as f64);
    }
    for (i, s) in sounds.iter().enumerate() {
        names.constants.insert(s.0.clone(), i as f64);
    }
    for (i, r) in rooms.iter().enumerate() {
        names.constants.insert(r.name.clone(), i as f64);
    }
    for (i, o) in objects.iter().enumerate() {
        names.objects.insert(o.name.clone(), i as i32);
    }
    names.scripts = scripts.iter().map(|s| s.0.clone()).collect();

    // Code
    let mut tables = Tables::new();
    let mut strings = Strings::default();
    let mut code = Vec::new();
    let mut add_code = |code_name: String, src: &str| -> Result<usize, String> {
        code.push(compile(&mut tables, &mut strings, &names, &code_name, src)?);
        Ok(code.len() - 1)
    };
    let mut game_scripts = Vec::new();
    for (name, src) in &scripts {
        game_scripts.push((name.clone(), add_code(format!("gml_Script_{}", name), src)?));
    }
    let mut game_objects = Vec::new();
    for obj in &objects {
        let mut events = Vec::new();
        for (event_name, src) in &obj.events {
            let (kind, sub) = event(event_name, &names.objects)?;
            let code_name = format!("gml_Object_{}_{}_{}", obj.name, EVENT_NAMES[kind as usize], sub);
            events.push((kind, sub, add_code(code_name, src)?));
        }
        let index_of = |key: &str, list: &dyn Fn(&str) -> Option<i32>| -> Result<i32, String> {
            match obj.options.get(key) {
                Some(name) => list(name).ok_or(format!("object {}: no {} {}", obj.name, key, name)),
                None => Ok(-1),
            }
        };
        let sprite = index_of("sprite", &|n| sprites.iter().position(|s| s.name == n).map(|i| i as i32))?;
        let parent = index_of("parent", &|n| names.objects.get(n).copied())?;
        game_objects.push(write::Object {
            name: obj.name.clone(),
            sprite,
            visible: !obj.options.contains_key("invisible"),
            solid: obj.options.contains_key("solid"),
            depth: obj.options.get("depth").map_or(Ok(0), |d| number(d, "depth"))?,
            persistent: obj.options.contains_key("persistent"),
            parent: if parent == -1 { -100 } else { parent },
            events,
        });
    }
    let mut game_rooms = Vec::new();
    let mut next_id = 100000;
    for room in &rooms {
        let creation_code = if room.code.trim().is_empty() {
            -1
        } else {
            add_code(format!("gml_Room_{}_Create", room.name), &room.code)? as i32
        };
        let mut instances = Vec::new();
        for (i, inst) in room.instances.iter().enumerate() {
            next_id += 1;
            let creation_code = if inst.code.trim().is_empty() {
                -1
            } else {
                add_code(format!("gml_RoomCC_{}_{}_Create", room.name, i), &inst.code)? as i32
            };
            instances.push(write::RoomInstance {
                x: inst.x,
                y: inst.y,
                object: *names.objects.get(&inst.object).ok_or(format!("room {}: no object {}", room.name, inst.object))?,
                id: next_id,
                creation_code,
            });
        }
        let option = |key: &str, default: u32| room.options.get(key).map_or(Ok(default), |v| number(v, key));
        game_rooms.push(write::Room {
            name: room.name.clone(),
            width: option("width", 320)?,
            height: option("height", 240)?,
            speed: option("speed", 60)?,
            persistent: room.options.contains_key("persistent"),
            view: match room.options.contains_key("view_width") {
                true => Some((option("view_width", 0)? as i32, option("view_height", 240)? as i32)),
                false => None,
            },
            colour: 0x404040,
            creation_code,
            instances,
        });
    }
    drop(add_code);

    // Sprites: every frame side by side on one texture page, each with its edges repeated around it. The page's sides
    // are powers of two, as the IDE makes them.
    let page_width: u32 = sprites
        .iter()
        .map(|s| (s.width + 2 * PAGE_BORDER) * s.frames.len() as u32)
        .sum::<u32>()
        .max(1)
        .next_power_of_two();
    let page_height: u32 =
        (sprites.iter().map(|s| s.height).max().unwrap_or(1) + 2 * PAGE_BORDER).next_power_of_two();
    let mut page = vec![0u8; (page_width * page_height * 4) as usize];
    let mut texture_items = Vec::new();
    let mut game_sprites = Vec::new();
    let mut left = PAGE_BORDER;
    for s in &sprites {
        let mut frames = Vec::new();
        let mut masks = Vec::new();
        let mut bbox = [i32::MAX, i32::MIN, i32::MIN, i32::MAX]; // left, right, bottom, top
        for rows in &s.frames {
            if rows.len() != s.height as usize || rows.iter().any(|r| r.chars().count() != s.width as usize) {
                return Err(format!("sprite {}: each frame must be {}x{}", s.name, s.width, s.height))
            }
            let stride = (s.width as usize + 7) / 8;
            let mut mask = vec![0u8; stride * s.height as usize];
            // Where a pixel of the frame, or of the border around it, is on the page
            let at = |x: i32, y: i32| {
                let (x, y) = (left as i32 + x, PAGE_BORDER as i32 + y);
                (y as usize * page_width as usize + x as usize) * 4
            };
            for (y, row) in rows.iter().enumerate() {
                for (x, c) in row.chars().enumerate() {
                    if let Some(colour) = pixel_colour(c) {
                        mask[y * stride + x / 8] |= 0x80 >> (x % 8);
                        let to = at(x as i32, y as i32);
                        page[to..to + 4].copy_from_slice(&colour);
                        bbox[0] = bbox[0].min(x as i32);
                        bbox[1] = bbox[1].max(x as i32);
                        bbox[2] = bbox[2].max(y as i32);
                        bbox[3] = bbox[3].min(y as i32);
                    }
                }
            }
            let (width, height, border) = (s.width as i32, s.height as i32, PAGE_BORDER as i32);
            for y in -border..height + border {
                for x in -border..width + border {
                    let from = at(x.clamp(0, width - 1), y.clamp(0, height - 1));
                    page.copy_within(from..from + 4, at(x, y));
                }
            }
            frames.push(texture_items.len());
            texture_items.push(write::TextureItem {
                source: [left as u16, PAGE_BORDER as u16, s.width as u16, s.height as u16],
                target: [0, 0, s.width as u16, s.height as u16],
                bound: [s.width as u16, s.height as u16],
                page: 0,
            });
            left += s.width + 2 * PAGE_BORDER;
            masks.push(mask);
        }
        if bbox[0] == i32::MAX {
            bbox = [0, s.width as i32 - 1, s.height as i32 - 1, 0];
        }
        if !s.precise {
            // A rectangle: one mask, the bounding box filled in
            let stride = (s.width as usize + 7) / 8;
            let mut mask = vec![0u8; stride * s.height as usize];
            for y in bbox[3]..=bbox[2] {
                for x in bbox[0]..=bbox[1] {
                    mask[y as usize * stride + x as usize / 8] |= 0x80 >> (x % 8);
                }
            }
            masks = vec![mask];
        }
        game_sprites.push(write::Sprite {
            name: s.name.clone(),
            width: s.width,
            height: s.height,
            bbox,
            collision_kind: s.precise as u32,
            origin: s.origin,
            frames,
            masks,
        });
    }

    let game = Game {
        name: game_name.into(),
        display_name: game_name.into(),
        window: (game_rooms.first().map_or(320, |r| r.width), game_rooms.first().map_or(240, |r| r.height)),
        textures: vec![media::png(page_width, page_height, &page)],
        texture_items,
        sprites: game_sprites,
        sounds: sounds
            .iter()
            .enumerate()
            .map(|(i, (name, _))| write::Sound { name: name.clone(), file: format!("{}.wav", name), audio: i as i32 })
            .collect(),
        audio: sounds.iter().map(|(_, secs)| media::silent_wav(*secs)).collect(),
        scripts: game_scripts,
        objects: game_objects,
        rooms: game_rooms,
        variable_slots: tables.slots(),
        variables: tables.variables,
        functions: tables.functions,
        code,
    };
    Ok(game.write(strings))
}
