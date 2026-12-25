//! Development tool: reads a GameMaker: Studio data file (or an exe with one built in), checks it and prints a
//! summary. With a code name as a second argument, prints that code's disassembly instead.
//!
//!     cargo run --release --example dump -- path/to/data.win [gml_Object_player_Step_0]

use gmsdata::{bytecode, GmsData};
use std::collections::BTreeMap;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let Some(path) = args.get(1) else {
        eprintln!("usage: dump <data.win or exe> [code name]");
        std::process::exit(2);
    };
    if args.get(2).map(String::as_str) == Some("--summary") {
        // The quick look game lists use (only chunk headers are read)
        let started = std::time::Instant::now();
        let raw = std::fs::read(path).expect("can't read the file");
        let at = if raw.starts_with(b"FORM") { Some(0) } else { gmsdata::find_in_exe(&raw) };
        let summary = at.and_then(|at| {
            let mut r = std::io::Cursor::new(&raw[..]);
            r.set_position(at as u64);
            gmsdata::summarize(&mut r)
        });
        println!("{:?} in {:?} (including reading the file)", summary, started.elapsed());
        return
    }
    let mut raw = std::fs::read(path).expect("can't read the file");
    if !raw.starts_with(b"FORM") {
        let started = std::time::Instant::now();
        let found = gmsdata::find_in_exe(&raw);
        let searched = started.elapsed();
        match found {
            Some(at) => {
                println!("data found inside the file at {:#x} (searched in {:?})", at, searched);
                raw.drain(..at);
            },
            None => {
                eprintln!("no GameMaker: Studio data in this file (searched {} MB in {:?})", raw.len() >> 20, searched);
                std::process::exit(1);
            },
        }
    }
    let started = std::time::Instant::now();
    let data = match GmsData::parse(raw) {
        Ok(data) => data,
        Err(e) => {
            eprintln!("failed to read: {}", e);
            std::process::exit(1);
        },
    };
    let elapsed = started.elapsed();

    // Lists for working out what a runner needs: every variable (name, instance type, id, uses), every function
    // called (name, uses), and how objects' events are made up
    if args.get(2).map(String::as_str) == Some("--vars") {
        for v in &data.variables {
            println!("{}\t{}\t{}\t{}", v.name, v.instance_type, v.id, v.occurrences);
        }
        return
    }
    if args.get(2).map(String::as_str) == Some("--funcs") {
        for f in &data.functions {
            let script = data.scripts.iter().flatten().any(|s| s.name == f.name);
            println!("{}\t{}\t{}", f.name, f.occurrences, if script { "script" } else { "" });
        }
        return
    }
    if args.get(2).map(String::as_str) == Some("--actions") {
        let mut shapes = std::collections::BTreeMap::new();
        for o in data.objects.iter().flatten() {
            for (ty, list) in o.events.iter().enumerate() {
                for ev in list {
                    let shape = ev
                        .actions
                        .iter()
                        .map(|a| format!("{}/{}/k{}/e{}/q{}/w{}", a.lib_id, a.id, a.kind, a.exe_type, a.is_question as u8, a.who))
                        .collect::<Vec<_>>()
                        .join(" ");
                    *shapes.entry((ty, shape)).or_insert(0) += 1;
                }
            }
        }
        for ((ty, shape), n) in shapes {
            println!("type {:2} x{:5}: {}", ty, n, shape);
        }
        return
    }
    if args.get(2).map(String::as_str) == Some("--sounds") {
        println!("audio groups: {:?}", data.audio_groups);
        for (i, s) in data.sounds.iter().enumerate() {
            if let Some(s) = s {
                let size = usize::try_from(s.audio).ok().and_then(|a| data.audio_data(a)).map_or(0, <[u8]>::len);
                println!(
                    "{}\t{}\tflags {:#x}\t{}\t{}\tvolume {}\tpitch {}\tgroup {}\taudio {} ({} bytes)",
                    i, s.name, s.flags, s.kind, s.file, s.volume, s.pitch, s.group, s.audio, size
                );
            }
        }
        return
    }
    if args.get(2).map(String::as_str) == Some("--fonts") {
        for (i, f) in data.fonts.iter().enumerate() {
            if let Some(f) = f {
                println!(
                    "{}\t{}\tsize {}\trange {}..{}\tscale {}x{}\ttexture {:?}",
                    i,
                    f.name,
                    f.size,
                    f.range_start,
                    f.range_end,
                    f.scale_x,
                    f.scale_y,
                    f.texture.map(|t| data.texture_items[t])
                );
                for g in f.glyphs.iter().take(6) {
                    println!("\t{:?}", g);
                }
            }
        }
        return
    }
    if args.get(2).map(String::as_str) == Some("--objects") {
        for (i, o) in data.objects.iter().enumerate() {
            if let Some(o) = o {
                let events: Vec<String> = o
                    .events
                    .iter()
                    .enumerate()
                    .flat_map(|(ty, list)| list.iter().map(move |e| format!("{}:{}", ty, e.subtype)))
                    .collect();
                println!(
                    "{:4} {:32} parent {:4} sprite {:4} depth {:6} persistent {} events {}",
                    i,
                    o.name,
                    o.parent,
                    o.sprite,
                    o.depth,
                    o.persistent as u8,
                    events.join(" ")
                );
            }
        }
        return
    }
    if args.get(2).map(String::as_str) == Some("--events") {
        let mut used = std::collections::BTreeMap::new();
        for o in data.objects.iter().flatten() {
            for (ty, list) in o.events.iter().enumerate() {
                for ev in list {
                    // Collision events' subtypes are objects, so they're counted together
                    let sub = if ty == 4 { -1 } else { ev.subtype as i64 };
                    *used.entry((ty, sub)).or_insert(0) += 1;
                }
            }
        }
        for ((ty, sub), n) in used {
            println!("type {:2} subtype {:4}: {}", ty, sub, n);
        }
        return
    }
    // Every piece of code, for searching while developing (the authors' work: keep it local)
    if args.get(2).map(String::as_str) == Some("--sprites") {
        for (i, s) in data.sprites.iter().enumerate() {
            if let Some(s) = s {
                println!(
                    "{}\t{}\t{}x{}\tbbox l{} r{} b{} t{}\tmode {}\tkind {}\torigin {},{}\tframes {}\tmasks {}\ttransparent {} smooth {} preload {}",
                    i, s.name, s.width, s.height, s.bbox_left, s.bbox_right, s.bbox_bottom, s.bbox_top, s.bbox_mode,
                    s.collision_kind, s.origin_x, s.origin_y, s.frames.len(), s.masks.len(), s.transparent, s.smooth, s.preload
                );
            }
        }
        return
    }
    if args.get(2).map(String::as_str) == Some("--all") {
        for code in &data.code {
            println!("=== {} (locals {}, arguments {})", code.name, code.locals, code.arguments);
            print!("{}", bytecode::disassemble(&data, code));
        }
        return
    }
    if args.get(2).map(String::as_str) == Some("--texstats") {
        // How much memory the texture items take when cut out at full size, against what's on the pages
        let mut used = std::collections::HashSet::new();
        for s in data.sprites.iter().flatten() {
            used.extend(s.frames.iter().flatten().copied());
        }
        used.extend(data.backgrounds.iter().flatten().filter_map(|b| b.texture));
        used.extend(data.fonts.iter().flatten().filter_map(|f| f.texture));
        let (mut bound, mut source) = (0u64, 0u64);
        let mut big: Vec<(u64, usize)> = Vec::new();
        for &i in &used {
            let t = &data.texture_items[i];
            let b = u64::from(t.bound_w) * u64::from(t.bound_h) * 4;
            bound += b;
            source += u64::from(t.source_w) * u64::from(t.source_h) * 4;
            big.push((b, i));
        }
        println!("used items {} / full size {} MB / on the pages {} MB", used.len(), bound >> 20, source >> 20);
        for page in 0..data.texture_count() {
            if let Some(png) = data.texture_png(page) {
                let w = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
                let h = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
                println!("page {} {}x{}", page, w, h);
            }
        }
        big.sort_unstable_by(|a, b| b.cmp(a));
        let mut sprite_of = std::collections::HashMap::new();
        for s in data.sprites.iter().flatten() {
            for i in s.frames.iter().flatten() {
                sprite_of.insert(*i, s.name.clone());
            }
        }
        for b in data.backgrounds.iter().flatten() {
            if let Some(i) = b.texture {
                sprite_of.insert(i, b.name.clone());
            }
        }
        for (bytes, i) in big.iter().take(12) {
            let t = &data.texture_items[*i];
            println!(
                "  {:6} KB {:24} bound {}x{} on page {}x{}",
                bytes >> 10,
                sprite_of.get(i).map_or("?", |s| s.as_str()),
                t.bound_w,
                t.bound_h,
                t.source_w,
                t.source_h
            );
        }
        return
    }
    if args.get(2).map(String::as_str) == Some("--where") {
        // Which rooms have instances of an object
        let name = args.get(3).map(String::as_str).unwrap_or("");
        let Some(object) = data.objects.iter().position(|o| o.as_ref().map_or(false, |o| o.name == name)) else {
            eprintln!("no object named {}", name);
            return
        };
        for (i, room) in data.rooms.iter().enumerate() {
            if let Some(room) = room {
                let count = room.instances.iter().filter(|inst| inst.object as usize == object).count();
                if count > 0 {
                    println!("{:4} {:24} {} instance(s)", i, room.name, count);
                }
            }
        }
        return
    }
    if args.get(2).map(String::as_str) == Some("--shaders") {
        // Shader names and attributes, or with a name, that shader's GLSL ES sources
        for (i, shader) in data.shaders.iter().enumerate() {
            if let Some(s) = shader {
                match args.get(3) {
                    Some(name) if name == &s.name => print!("// vertex\n{}\n// fragment\n{}\n", s.vertex, s.fragment),
                    Some(_) => (),
                    None => println!(
                        "{:3} {:24} vertex {} bytes, fragment {} bytes, attributes {:?}",
                        i,
                        s.name,
                        s.vertex.len(),
                        s.fragment.len(),
                        s.attributes
                    ),
                }
            }
        }
        return
    }
    if args.get(2).map(String::as_str) == Some("--instances") {
        // A room's instances: id, object, position and whether it has creation code
        let name = args.get(3).map(String::as_str).unwrap_or("");
        let Some(room) = data.rooms.iter().flatten().find(|r| r.name == name) else {
            eprintln!("no room named {}", name);
            return
        };
        for inst in &room.instances {
            let object = usize::try_from(inst.object)
                .ok()
                .and_then(|i| data.objects.get(i))
                .and_then(|o| o.as_ref())
                .map_or("?", |o| o.name.as_str());
            println!(
                "{:6} {:32} at {},{} scale {}x{}{}{}",
                inst.id,
                object,
                inst.x,
                inst.y,
                inst.scale_x,
                inst.scale_y,
                if inst.creation_code >= 0 { " code " } else { "" },
                usize::try_from(inst.creation_code).ok().and_then(|i| data.code.get(i)).map_or("", |c| c.name.as_str())
            );
        }
        return
    }
    if args.get(2).map(String::as_str) == Some("--views") {
        // One line per visible view: room, view and port rectangles
        for (i, room) in data.rooms.iter().enumerate() {
            if let Some(room) = room {
                for (v, view) in room.views.iter().enumerate().filter(|(_, v)| v.visible) {
                    println!(
                        "{:4} {:24} {}x{} views {} | view {} {},{} {}x{} port {},{} {}x{}",
                        i,
                        room.name,
                        room.width,
                        room.height,
                        room.flags & 1,
                        v,
                        view.view_x,
                        view.view_y,
                        view.view_w,
                        view.view_h,
                        view.port_x,
                        view.port_y,
                        view.port_w,
                        view.port_h
                    );
                }
            }
        }
        return
    }
    if args.get(2).map(String::as_str) == Some("--rooms") {
        for (i, room) in data.rooms.iter().enumerate() {
            if let Some(room) = room {
                println!(
                    "{:4} {:24} {}x{} instances {} tiles {} views {} creation {}",
                    i,
                    room.name,
                    room.width,
                    room.height,
                    room.instances.len(),
                    room.tiles.len(),
                    room.flags & 1,
                    room.creation_code
                );
            }
        }
        return
    }
    if let Some(name) = args.get(2) {
        match data.code.iter().find(|c| &c.name == name) {
            Some(code) => {
                println!("{} (locals {}, arguments {})", code.name, code.locals, code.arguments);
                print!("{}", bytecode::disassemble(&data, code));
            },
            None => eprintln!("no code named {}", name),
        }
        return
    }

    let g = &data.general;
    println!("read in {:?}", elapsed);
    println!("name {:?} / display name {:?} / file name {:?} / config {:?}", g.name, g.display_name, g.file_name, g.config);
    println!(
        "bytecode {} / version {}.{}.{}.{} / window {}x{} / info {:#x} / game id {} / debugger disabled {}",
        g.bytecode_version,
        g.version[0],
        g.version[1],
        g.version[2],
        g.version[3],
        g.window_width,
        g.window_height,
        g.info,
        g.game_id,
        g.disable_debugger
    );
    println!("last object {} / last tile {} / steam app {}", g.last_object, g.last_tile, g.steam_app_id);
    let chunks: Vec<String> = data
        .chunks
        .iter()
        .map(|c| format!("{}:{}", String::from_utf8_lossy(&c.name), c.range.len()))
        .collect();
    println!("chunks {}", chunks.join(" "));
    let count = |n: usize, some: usize| if n == some { format!("{}", n) } else { format!("{} ({} present)", n, some) };
    println!(
        "sprites {} / backgrounds {} / sounds {} / paths {} / scripts {} / fonts {} / timelines {} / objects {} / rooms {}",
        count(data.sprites.len(), data.sprites.iter().flatten().count()),
        count(data.backgrounds.len(), data.backgrounds.iter().flatten().count()),
        count(data.sounds.len(), data.sounds.iter().flatten().count()),
        count(data.paths.len(), data.paths.iter().flatten().count()),
        count(data.scripts.len(), data.scripts.iter().flatten().count()),
        count(data.fonts.len(), data.fonts.iter().flatten().count()),
        count(data.timelines.len(), data.timelines.iter().flatten().count()),
        count(data.objects.len(), data.objects.iter().flatten().count()),
        count(data.rooms.len(), data.rooms.iter().flatten().count()),
    );
    println!(
        "texture items {} / texture pages {} / embedded audio {} / audio groups {:?} / code {} / variables {} {:?} / functions {} / code locals {} / strings {} / global scripts {:?}",
        data.texture_items.len(),
        data.texture_count(),
        data.audio_count(),
        data.audio_groups,
        data.code.len(),
        data.variables.len(),
        data.variable_counts,
        data.functions.len(),
        data.code_locals.len(),
        data.strings.len(),
        data.global_scripts,
    );

    // Texture pages: sizes from the PNG headers, and texture items must fit on them
    let pages: Vec<(u32, u32)> = (0..data.texture_count())
        .map(|i| {
            let png = data.texture_png(i).unwrap();
            let w = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
            let h = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
            (w, h)
        })
        .collect();
    println!("texture page sizes {:?}", pages);
    let mut bad_items = 0;
    for item in &data.texture_items {
        let fits = pages.get(item.page as usize).map_or(false, |&(w, h)| {
            u32::from(item.source_x) + u32::from(item.source_w) <= w
                && u32::from(item.source_y) + u32::from(item.source_h) <= h
                && item.target_x + item.target_w <= item.bound_w.max(item.target_x + item.target_w)
        });
        if !fits {
            bad_items += 1;
        }
    }
    println!("texture items that don't fit their page: {}", bad_items);

    // Sprites: masks per frame and sizes
    let mut mask_kinds = BTreeMap::new();
    for sprite in data.sprites.iter().flatten() {
        let kind = if sprite.masks.len() == sprite.frames.len() {
            "one per frame"
        } else if sprite.masks.len() == 1 {
            "one"
        } else if sprite.masks.is_empty() {
            "none"
        } else {
            "other"
        };
        *mask_kinds.entry((sprite.collision_kind, kind)).or_insert(0) += 1;
        for frame in sprite.frames.iter().flatten() {
            let item = &data.texture_items[*frame];
            if u32::from(item.bound_w) != sprite.width || u32::from(item.bound_h) != sprite.height {
                println!(
                    "  sprite {} is {}x{} but a frame is {}x{}",
                    sprite.name, sprite.width, sprite.height, item.bound_w, item.bound_h
                );
                break
            }
        }
    }
    println!("sprite masks by collision kind: {:?}", mask_kinds);
    for sprite in data.sprites.iter().flatten().take(3) {
        println!(
            "  sprite {} {}x{} origin {},{} bbox l{} r{} t{} b{} kind {} frames {} masks {}",
            sprite.name,
            sprite.width,
            sprite.height,
            sprite.origin_x,
            sprite.origin_y,
            sprite.bbox_left,
            sprite.bbox_right,
            sprite.bbox_top,
            sprite.bbox_bottom,
            sprite.collision_kind,
            sprite.frames.len(),
            sprite.masks.len()
        );
    }
    for bg in data.backgrounds.iter().flatten().take(3) {
        println!("  background {} texture {:?}", bg.name, bg.texture.map(|t| data.texture_items[t]));
    }
    for font in data.fonts.iter().flatten().take(3) {
        println!(
            "  font {} {:?} size {} bold {} range {}..{} glyphs {} first {:?}",
            font.name,
            font.display_name,
            font.size,
            font.bold,
            font.range_start,
            font.range_end,
            font.glyphs.len(),
            font.glyphs.first()
        );
    }
    for sound in data.sounds.iter().flatten().take(6) {
        println!(
            "  sound {} kind {:?} file {:?} flags {:#x} volume {} pitch {} group {} audio {}",
            sound.name, sound.kind, sound.file, sound.flags, sound.volume, sound.pitch, sound.group, sound.audio
        );
    }
    for path in data.paths.iter().flatten().take(2) {
        println!("  path {} points {} closed {}", path.name, path.points.len(), path.closed);
    }
    for timeline in data.timelines.iter().flatten().take(2) {
        println!("  timeline {} moments {}", timeline.name, timeline.moments.len());
    }

    // Objects and their events
    let mut action_counts = BTreeMap::new();
    let mut event_type_counts = BTreeMap::new();
    for object in data.objects.iter().flatten() {
        *event_type_counts.entry(object.events.len()).or_insert(0) += 1;
        for events in &object.events {
            for event in events {
                *action_counts.entry(event.actions.len()).or_insert(0) += 1;
                for action in &event.actions {
                    if data.code_at(action.code).is_none() {
                        println!("  object {} has an action without code: {:?}", object.name, action);
                    }
                }
            }
        }
    }
    println!("event type list lengths {:?} / actions per event {:?}", event_type_counts, action_counts);
    for object in data.objects.iter().flatten().take(4) {
        let data = &data;
        let events: Vec<String> = object
            .events
            .iter()
            .enumerate()
            .flat_map(|(t, list)| {
                list.iter().map(move |e| {
                    let code = e.actions.first().and_then(|a| data.code_at(a.code)).map_or("-", |c| c.name.as_str());
                    format!("{},{}={}", t, e.subtype, code)
                })
            })
            .collect();
        println!(
            "  object {} sprite {} depth {} parent {} mask {} visible {} solid {} persistent {} events [{}]",
            object.name,
            object.sprite,
            object.depth,
            object.parent,
            object.mask,
            object.visible,
            object.solid,
            object.persistent,
            events.join(" ")
        );
    }

    let mut extra_events = BTreeMap::new();
    for object in data.objects.iter().flatten() {
        for (t, list) in object.events.iter().enumerate().skip(12) {
            for event in list {
                *extra_events.entry((t, event.subtype)).or_insert(0) += 1;
            }
        }
    }
    println!("events in lists past the 12th: {:?}", extra_events);

    // Rooms
    let mut tile_backgrounds = BTreeMap::new();
    for room in data.rooms.iter().flatten() {
        for tile in &room.tiles {
            let ok = data.backgrounds.get(tile.background as usize).map_or(false, |b| b.is_some());
            *tile_backgrounds.entry(if ok { "valid" } else { "invalid" }).or_insert(0) += 1;
        }
    }
    println!("tile backgrounds {:?}", tile_backgrounds);
    let first = g.room_order.first().copied().unwrap_or(-1);
    for (i, room) in data.rooms.iter().enumerate() {
        let Some(room) = room else { continue };
        if i as i32 != first && i > 1 {
            continue
        }
        println!(
            "  room {} ({}){} {}x{} speed {} colour {:#08x} show {} persistent {} flags {} creation {:?} caption {:?}",
            i,
            room.name,
            if i as i32 == first { " [first]" } else { "" },
            room.width,
            room.height,
            room.speed,
            room.colour,
            room.show_colour,
            room.persistent,
            room.flags,
            data.code_at(room.creation_code).map(|c| &c.name),
            room.caption
        );
        for bg in room.backgrounds.iter().filter(|b| b.visible || b.background >= 0) {
            println!("    background {:?}", bg);
        }
        for view in room.views.iter().filter(|v| v.visible) {
            println!("    view {:?}", view);
        }
        println!("    instances {} / tiles {}", room.instances.len(), room.tiles.len());
        for inst in room.instances.iter().take(4) {
            let name = data.objects.get(inst.object as usize).and_then(|o| o.as_ref()).map_or("?", |o| o.name.as_str());
            println!("    instance {} {} at {},{} scale {},{} colour {:#x} angle {} creation {:?} pre-create {}",
                inst.id, name, inst.x, inst.y, inst.scale_x, inst.scale_y, inst.colour, inst.angle,
                data.code_at(inst.creation_code).map(|c| &c.name), inst.pre_create_code);
        }
        for tile in room.tiles.iter().take(2) {
            println!("    tile {:?}", tile);
        }
    }

    // Code: every instruction must decode, references must point at real variables and functions, branches must land
    // inside the code, and each piece should end with a return or an exit
    let mut opcodes = BTreeMap::new();
    let mut problems = 0;
    let mut access_kinds = BTreeMap::new();
    let mut instance_kinds = BTreeMap::new();
    for code in &data.code {
        let words = &code.words;
        let mut starts = vec![false; words.len() + 1];
        let mut i = 0;
        let mut branches = Vec::new();
        while i < words.len() {
            starts[i] = true;
            let word = words[i];
            let op = bytecode::opcode(word);
            *opcodes.entry(op).or_insert(0) += 1;
            let len = bytecode::length(word);
            match op {
                bytecode::op::PUSH | bytecode::op::PUSHLOC | bytecode::op::PUSHGLB | bytecode::op::PUSHBLTN | bytecode::op::POP
                    if op == bytecode::op::POP || bytecode::type1(word) == bytecode::data_type::VARIABLE =>
                {
                    let reference = words.get(i + 1).copied().unwrap_or(u32::MAX);
                    if bytecode::reference_index(reference) >= data.variables.len() {
                        problems += 1;
                    }
                    *access_kinds.entry(bytecode::reference_access(reference)).or_insert(0) += 1;
                    *instance_kinds.entry(bytecode::short(word)).or_insert(0) += 1;
                },
                bytecode::op::CALL => {
                    let reference = words.get(i + 1).copied().unwrap_or(u32::MAX);
                    if bytecode::reference_index(reference) >= data.functions.len() {
                        problems += 1;
                    }
                },
                bytecode::op::B | bytecode::op::BT | bytecode::op::BF | bytecode::op::PUSHENV => {
                    branches.push((i, i as i64 + i64::from(bytecode::branch_offset(word))));
                },
                bytecode::op::POPENV if word & 0xFF_FFFF != bytecode::POPENV_EXIT => {
                    branches.push((i, i as i64 + i64::from(bytecode::branch_offset(word))));
                },
                bytecode::op::CONV
                | bytecode::op::MUL
                | bytecode::op::DIV
                | bytecode::op::REM
                | bytecode::op::MOD
                | bytecode::op::ADD
                | bytecode::op::SUB
                | bytecode::op::AND
                | bytecode::op::OR
                | bytecode::op::XOR
                | bytecode::op::NEG
                | bytecode::op::NOT
                | bytecode::op::SHL
                | bytecode::op::SHR
                | bytecode::op::CMP
                | bytecode::op::PUSHI
                | bytecode::op::DUP
                | bytecode::op::RET
                | bytecode::op::EXIT
                | bytecode::op::POPZ
                | bytecode::op::POPENV
                | bytecode::op::PUSH
                | bytecode::op::BREAK => (),
                _ => {
                    if problems < 20 {
                        println!("  {}: unknown opcode {:#010x} at word {}", code.name, word, i);
                    }
                    problems += 1;
                    break
                },
            }
            i += len;
        }
        starts[words.len()] = true;
        for (from, to) in branches {
            if to < 0 || to as usize > words.len() || !starts[to as usize] {
                if problems < 20 {
                    println!("  {}: branch at {} goes to {}, not an instruction", code.name, from, to);
                }
                problems += 1;
            }
        }
    }
    let names: BTreeMap<String, usize> = opcodes.iter().map(|(op, n)| (format!("{:#04x}", op), *n)).collect();
    println!("opcodes {:?}", names);
    println!("variable access kinds {:?}", access_kinds);
    println!("instance types {:?}", instance_kinds);
    println!("code problems: {}", problems);

    // Which built-in functions the game calls, most-used first
    let scripts: std::collections::HashSet<&str> = data.scripts.iter().flatten().map(|s| s.name.as_str()).collect();
    let mut calls: Vec<(&str, u32)> = data
        .functions
        .iter()
        .filter(|f| !scripts.contains(f.name.as_str()))
        .map(|f| (f.name.as_str(), f.occurrences))
        .collect();
    calls.sort_by(|a, b| b.1.cmp(&a.1));
    println!("built-in functions called: {}", calls.len());
    let list: Vec<String> = calls.iter().map(|(n, c)| format!("{}:{}", n, c)).collect();
    println!("{}", list.join(" "));
}
