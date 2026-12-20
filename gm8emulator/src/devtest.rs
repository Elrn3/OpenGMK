//! Development-only test harness for compatibility checks (local patch, not upstream).
//!
//! Everything here is inert unless one of these environment variables is set:
//!   GM8DEV_SHOTS       comma-separated frame numbers to screenshot, e.g. "60,300,900"
//!   GM8DEV_SHOT_DIR    directory for the PNG files (default: current directory)
//!   GM8DEV_EXIT        exit the game after this many frames
//!   GM8DEV_KEYS        scripted input, comma-separated "FRAME:+VK" (press) / "FRAME:-VK" (release), VK as decimal
//!                      ("box:-VK" lets go of a key while the next pop-up box is up)
//!                      virtual-key code, e.g. "100:+16,104:-16" taps Shift at frame 100. Also "FRAME:@X;Y" moves
//!                      the mouse (window coordinates) and "FRAME:+M1" / "FRAME:-M1" presses / releases a mouse
//!                      button (1 left, 2 right, 3 middle). "FRAME:close" closes the window, and "FRAME:quit"
//!                      quits like the Android app: Esc, then close
//!   GM8DEV_DUMMY_DLLS  if set, every DLL call returns a dummy value instead of running the DLL
//!                      (simulates a platform such as Android where Windows DLLs cannot run)
//!   GM8DEV_LOG_AUDIO   if set, calls to audio DLLs (supersound etc.) are logged too, and so are the sounds a
//!                      GameMaker: Studio game plays
//!   GM8DEV_AUDIO_DUMP  file to write the mixed audio to (raw f32) instead of playing it
//!   GM8DEV_TRACE       comma-separated names of GML functions whose calls are logged with their arguments and
//!                      result, e.g. "room_goto,file_bin_read_byte"
//!   GM8DEV_GOTO        "FRAME:ROOM" goes to a room (by name or number) at that frame, to test a part of a game
//!   GM8DEV_GOTO_DROP   an object (by name) whose instances aren't taken along by GM8DEV_GOTO, e.g. the player
//!   GM8DEV_DUMP_GML    file to write all of the game's GML to (scripts, events, timelines, creation code, with the
//!                      positions of the room instances that have creation code), as the game's own bytes, to find
//!                      out why a game misbehaves. Only for local debugging: the dump is the game author's work and
//!                      must not be shared
//!   GM8DEV_WAIT_KEYS   comma-separated virtual-key codes that answer keyboard_wait, one per call, as if each key had
//!                      been pressed and released (GM8DEV_KEYS input can't arrive while the game waits)
//!   GM8DEV_ANSWERS     answers to pop-up boxes (show_message, get_string and so on, see game/dialogs.rs), one per box,
//!                      separated by "|": the button's number (1 is the first; for show_question 1 is Yes and 2 No; 0
//!                      closes the box without a button), or for get_string and get_integer the text typed. Boxes left
//!                      without an answer get the first button, keeping any default text

use crate::game::Game;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex, OnceLock,
    },
};

/// GM8DEV_WAIT_KEYS: the keys that answer the next keyboard_wait calls
static WAIT_KEYS: Mutex<Option<VecDeque<u8>>> = Mutex::new(None);

/// The key that answers this keyboard_wait call (GM8DEV_WAIT_KEYS), if there is one left.
pub fn take_wait_key() -> Option<u8> {
    let mut keys = WAIT_KEYS.lock().ok()?;
    let keys = keys.get_or_insert_with(|| {
        let list = std::env::var("GM8DEV_WAIT_KEYS").unwrap_or_default();
        list.split(',').filter_map(|s| s.trim().parse().ok()).collect()
    });
    let key = keys.pop_front()?;
    eprintln!("[devtest] keyboard_wait answered with key {} at frame {}", key, FRAME.load(Ordering::Relaxed));
    Some(key)
}

/// GM8DEV_ANSWERS: the answers to the next pop-up boxes
static ANSWERS: Mutex<Option<VecDeque<String>>> = Mutex::new(None);

/// GM8DEV_KEYS "box:+VK" / "box:-VK": keys pressed or let go of while the next pop-up box is up
static BOX_KEYS: Mutex<Vec<(bool, u8)>> = Mutex::new(Vec::new());

/// The keys pressed or let go of while this pop-up box was up (see BOX_KEYS)
pub fn take_box_keys() -> Vec<(bool, u8)> {
    BOX_KEYS.lock().map(|mut keys| std::mem::take(&mut *keys)).unwrap_or_default()
}

/// The answer to this pop-up box (GM8DEV_ANSWERS), if there is one left.
pub fn take_dialog_answer() -> Option<String> {
    let mut answers = ANSWERS.lock().ok()?;
    let answers = answers.get_or_insert_with(|| match std::env::var("GM8DEV_ANSWERS") {
        Ok(list) if !list.is_empty() => list.split('|').map(str::to_string).collect(),
        _ => VecDeque::new(),
    });
    let answer = answers.pop_front()?;
    eprintln!("[devtest] pop-up box answered with {:?} at frame {}", answer, FRAME.load(Ordering::Relaxed));
    Some(answer)
}

/// GM8DEV_TRACE: the functions to log, by address (compiled GML only keeps the address of a function)
static TRACE: OnceLock<Option<HashMap<usize, &'static str>>> = OnceLock::new();
static TRACE_LINES: AtomicU64 = AtomicU64::new(0);

/// Reads GM8DEV_TRACE. Call this before the game's code runs; until then, nothing is traced.
pub fn init_trace() {
    TRACE.get_or_init(|| {
        let names = std::env::var("GM8DEV_TRACE").ok()?;
        let wanted = names.split(',').map(str::trim).filter(|s| !s.is_empty()).collect::<BTreeSet<_>>();
        let mut map = HashMap::new();
        for (&name, function) in crate::gml::mappings::FUNCTIONS.entries() {
            if wanted.contains(name) {
                let address = match function {
                    crate::gml::Function::Runtime(f) => *f as usize,
                    crate::gml::Function::Engine(f) => *f as usize,
                    crate::gml::Function::Volatile(f) | crate::gml::Function::Constant(f) => *f as usize,
                    crate::gml::Function::Pure(f) => *f as usize,
                };
                map.insert(address, name);
            }
        }
        eprintln!("[devtest] tracing {} of {} functions", map.len(), wanted.len());
        Some(map)
    });
}

/// Whether GM8DEV_TRACE is in use. Cheap, as the runtime asks this for every function call.
#[inline]
pub fn tracing() -> bool {
    matches!(TRACE.get(), Some(Some(_)))
}

/// Logs a call to a GML function if it's one of those in GM8DEV_TRACE (at most 20000 lines).
pub fn trace_call(address: usize, args: &[crate::gml::Value], result: &crate::gml::Result<crate::gml::Value>) {
    let Some(Some(map)) = TRACE.get() else { return };
    let Some(name) = map.get(&address) else { return };
    if TRACE_LINES.fetch_add(1, Ordering::Relaxed) >= 20_000 {
        return
    }
    let frame = FRAME.load(Ordering::Relaxed) + 1;
    match result {
        Ok(v) => eprintln!("[trace] f{} {}{:?} = {:?}", frame, name, args, v),
        Err(e) => eprintln!("[trace] f{} {}{:?} = ERROR {}", frame, name, args, e),
    }
}

/// GM8DEV_TRACE for GameMaker: Studio games, whose bytecode calls functions by name
static TRACE_NAMES: OnceLock<Option<BTreeSet<String>>> = OnceLock::new();

/// The names in GM8DEV_TRACE, if it's set
#[inline]
pub fn trace_names() -> Option<&'static BTreeSet<String>> {
    TRACE_NAMES
        .get_or_init(|| {
            let names = std::env::var("GM8DEV_TRACE").ok()?;
            Some(names.split(',').map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect())
        })
        .as_ref()
}

/// Logs a call made by a GameMaker: Studio game's bytecode (at most 20000 lines, shared with `trace_call`)
pub fn trace_gms_call(name: &str, args: &dyn std::fmt::Debug, result: &dyn std::fmt::Debug) {
    if TRACE_LINES.fetch_add(1, Ordering::Relaxed) >= 20_000 {
        return
    }
    let frame = FRAME.load(Ordering::Relaxed) + 1;
    eprintln!("[trace] f{} {}{:?} = {:?}", frame, name, args, result);
}

pub struct Config {
    shots: BTreeSet<u64>,
    shot_dir: PathBuf,
    exit_frame: Option<u64>,
    keys: BTreeMap<u64, Vec<Input>>,
    pub dummy_dlls: bool,
}

#[derive(Clone, Copy)]
enum Input {
    Key(bool, u8),
    Mouse(bool, i8),
    MouseMove(i32, i32),
    /// The window is closed, like with its close button
    Close,
    /// Quit like the Android app does: Esc, then close the window
    Quit,
}

static CONFIG: OnceLock<Option<Config>> = OnceLock::new();
static FRAME: AtomicU64 = AtomicU64::new(0);

pub fn config() -> Option<&'static Config> {
    CONFIG.get_or_init(load).as_ref()
}

pub fn dummy_dlls() -> bool {
    config().map_or(false, |c| c.dummy_dlls)
}

/// GM8DEV_EMULATE (or GM8DEV_DUMMY_DLLS): use the native DLL re-implementations even on Windows.
pub fn emulate() -> bool {
    std::env::var_os("GM8DEV_EMULATE").is_some() || dummy_dlls()
}

/// GM8DEV_DUMMY_AUDIO: only the known audio DLLs are replaced, other DLLs still run for real (Windows only).
pub fn dummy_audio() -> bool {
    std::env::var_os("GM8DEV_DUMMY_AUDIO").is_some()
}

fn load() -> Option<Config> {
    let shots = std::env::var("GM8DEV_SHOTS").ok();
    let exit = std::env::var("GM8DEV_EXIT").ok();
    let keys = std::env::var("GM8DEV_KEYS").ok();
    let dummy_dlls = std::env::var_os("GM8DEV_DUMMY_DLLS").is_some();
    if shots.is_none() && exit.is_none() && keys.is_none() && !dummy_dlls {
        return None
    }

    let shots = shots
        .iter()
        .flat_map(|s| s.split(','))
        .filter_map(|s| s.trim().parse::<u64>().ok())
        .collect::<BTreeSet<_>>();
    let shot_dir = std::env::var_os("GM8DEV_SHOT_DIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    let exit_frame = exit.and_then(|s| s.trim().parse::<u64>().ok());

    let mut key_map: BTreeMap<u64, Vec<Input>> = BTreeMap::new();
    for item in keys.iter().flat_map(|s| s.split(',')) {
        let Some((frame, action)) = item.trim().split_once(':') else { continue };
        if frame.trim().eq_ignore_ascii_case("box") {
            // Keys let go of (or pressed) while the next pop-up box is up, as a player does while reading it
            let action = action.trim();
            if let Ok(vk) = action.get(1..).unwrap_or_default().parse::<u8>() {
                BOX_KEYS.lock().unwrap().push((action.starts_with('+'), vk));
            }
            continue
        }
        let Ok(frame) = frame.trim().parse::<u64>() else { continue };
        let action = action.trim();
        let input = if action.eq_ignore_ascii_case("close") {
            Input::Close
        } else if action.eq_ignore_ascii_case("quit") {
            Input::Quit
        } else if let Some(pos) = action.strip_prefix('@') {
            let Some((x, y)) = pos.split_once(';') else { continue };
            let (Ok(x), Ok(y)) = (x.trim().parse(), y.trim().parse()) else { continue };
            Input::MouseMove(x, y)
        } else {
            let press = action.starts_with('+');
            let code = action.get(1..).unwrap_or_default();
            match code.strip_prefix(['M', 'm']) {
                Some(button) => match button.parse() {
                    Ok(button) => Input::Mouse(press, button),
                    Err(_) => continue,
                },
                None => match code.parse() {
                    Ok(vk) => Input::Key(press, vk),
                    Err(_) => continue,
                },
            }
        };
        key_map.entry(frame).or_default().push(input);
    }

    eprintln!(
        "[devtest] active: shots={:?} exit={:?} key_frames={} dummy_dlls={} shot_dir={}",
        shots,
        exit_frame,
        key_map.len(),
        dummy_dlls,
        shot_dir.display()
    );
    Some(Config { shots, shot_dir, exit_frame, keys: key_map, dummy_dlls })
}

static DLL_CALLS_LOGGED: AtomicU64 = AtomicU64::new(0);

/// GM8DEV_LOG_AUDIO: also log calls to the audio DLLs, which are left out by default because games call them a lot.
pub fn log_audio_calls() -> bool {
    static LOG_AUDIO: OnceLock<bool> = OnceLock::new();
    *LOG_AUDIO.get_or_init(|| std::env::var_os("GM8DEV_LOG_AUDIO").is_some())
}

/// Logs DLL calls (except the very chatty audio ones), capped to keep logs readable.
pub fn log_dll_call(dll: &str, sym: &str, args: &[crate::gml::Value], result: &crate::gml::Result<crate::gml::Value>) {
    let name = std::path::Path::new(dll).file_name().and_then(|s| s.to_str()).unwrap_or(dll).to_ascii_lowercase();
    let audio = matches!(name.as_str(), "supersound.dll" | "ssound.dll" | "gmfmodsimple.dll" | "caster.dll");
    if audio && !log_audio_calls() {
        return
    }
    let limit = if log_audio_calls() { 20_000 } else { 300 };
    if DLL_CALLS_LOGGED.fetch_add(1, Ordering::Relaxed) >= limit {
        return
    }
    let frame = FRAME.load(Ordering::Relaxed) + 1;
    match result {
        Ok(v) => eprintln!("[devtest] f{} call {}::{}{:?} = {:?}", frame, name, sym, args, v),
        Err(e) => eprintln!("[devtest] f{} call {}::{}{:?} = ERROR {}", frame, name, sym, args, e),
    }
}

/// Call before processing a frame: applies scripted key presses/releases for that frame.
pub fn before_frame(game: &mut Game) {
    let Some(cfg) = config() else { return };
    let next = FRAME.load(Ordering::Relaxed) + 1;
    if let Some((frame, room)) = std::env::var("GM8DEV_GOTO").ok().as_deref().and_then(|s| s.split_once(':')) {
        if frame.trim().parse::<u64>().ok() == Some(next) {
            let name = room.trim().as_bytes();
            let id = room.trim().parse::<i32>().ok().or_else(|| {
                let found = game.assets.rooms.iter().position(|r| r.as_ref().map_or(false, |r| r.name.as_ref() == name));
                found.map(|i| i as i32)
            });
            match id {
                Some(id) => {
                    // GM8DEV_GOTO_DROP: an object (such as the player) whose instances are left behind, so that the
                    // room makes its own instead of getting one placed for another room
                    if let Ok(drop) = std::env::var("GM8DEV_GOTO_DROP") {
                        let name = drop.trim().as_bytes();
                        let objects = &game.assets.objects;
                        if let Some(object) = objects.iter().position(|o| o.as_ref().map_or(false, |o| o.name.as_ref() == name)) {
                            let mut iter = game.room.instance_list.iter_by_object(object as i32);
                            while let Some(handle) = iter.next(&game.room.instance_list) {
                                game.room.instance_list.get(handle).persistent.set(false);
                                game.room.instance_list.mark_deleted(handle);
                            }
                        }
                    }
                    game.scene_change = Some(crate::game::SceneChange::Room(id))
                },
                None => eprintln!("[devtest] GM8DEV_GOTO: no room {}", room),
            }
        }
    }
    if let Some(events) = cfg.keys.get(&next) {
        for &input in events {
            match input {
                Input::Key(true, vk) => {
                    game.input.button_press(vk, true);
                    game.input.type_key(vk);
                },
                Input::Key(false, vk) => game.input.button_release(vk, true),
                Input::Mouse(true, button) => game.input.mouse_press(button, true),
                Input::Mouse(false, button) => game.input.mouse_release(button, true),
                Input::MouseMove(x, y) => game.input.mouse_move_to((x, y)),
                Input::Close => game.request_close(),
                Input::Quit => {
                    game.input.button_press(27, true);
                    game.input.button_release(27, true);
                    game.request_close();
                },
            }
        }
    }
}

/// Call after a frame has been processed. Returns true if the harness wants the game to exit.
pub fn after_frame(game: &mut Game) -> bool {
    let Some(cfg) = config() else { return false };
    let frame = FRAME.fetch_add(1, Ordering::Relaxed) + 1;
    if cfg.shots.contains(&frame) {
        save_shot(game, cfg, frame);
    }
    cfg.exit_frame.map_or(false, |exit| frame >= exit)
}

fn save_shot(game: &mut Game, cfg: &Config, frame: u64) {
    game.renderer.flush_queue();
    let (w, h) = (game.unscaled_width, game.unscaled_height);
    let rgba = game.renderer.get_pixels(0, 0, w as _, h as _);
    let Some(mut image) = image::RgbaImage::from_vec(w, h, rgba.into()) else {
        eprintln!("[devtest] frame {}: could not build image {}x{}", frame, w, h);
        return
    };
    crate::asset::sprite::process_image(&mut image, false, false, true);
    let path = cfg.shot_dir.join(format!("frame{:05}.png", frame));
    match image.save(&path) {
        Ok(()) => eprintln!("[devtest] saved {}", path.display()),
        Err(e) => eprintln!("[devtest] failed to save {}: {}", path.display(), e),
    }
}

/// GM8DEV_AUDIO_DUMP: path of a file that gets the mixed audio as raw 32-bit float samples (little-endian,
/// interleaved) instead of it being heard. The rate and channel count are printed when it starts.
pub fn audio_dump_path() -> Option<PathBuf> {
    std::env::var_os("GM8DEV_AUDIO_DUMP").map(PathBuf::from)
}

/// Writes what `inner` gives to a file and outputs silence (see `audio_dump_path`).
pub struct AudioDump<S> {
    inner: S,
    file: Option<std::io::BufWriter<std::fs::File>>,
}

impl<S: udon::source::Source> AudioDump<S> {
    pub fn new(inner: S, path: &std::path::Path) -> Self {
        let file = std::fs::File::create(path).map(std::io::BufWriter::new);
        match &file {
            Ok(_) => eprintln!(
                "[devtest] audio dump: {} Hz, {} channels, f32le -> {}",
                inner.sample_rate(),
                inner.channel_count(),
                path.display()
            ),
            Err(e) => eprintln!("[devtest] audio dump: can't create {}: {}", path.display(), e),
        }
        Self { inner, file: file.ok() }
    }
}

impl<S: udon::source::Source> udon::source::Source for AudioDump<S> {
    fn channel_count(&self) -> udon::source::ChannelCount {
        self.inner.channel_count()
    }

    fn sample_rate(&self) -> udon::source::SampleRate {
        self.inner.sample_rate()
    }

    fn write_samples(&mut self, buffer: &mut [udon::source::Sample]) -> usize {
        use std::io::Write;
        let count = self.inner.write_samples(buffer);
        if let Some(file) = &mut self.file {
            for sample in &buffer[..count] {
                let _ = file.write_all(&sample.to_le_bytes());
            }
            // The process can end at any moment, so keep the file complete
            let _ = file.flush();
        }
        buffer.iter_mut().for_each(|x| *x = 0.0);
        buffer.len()
    }

    fn reset(&mut self) {
        self.inner.reset()
    }
}

/// GM8DEV_DUMP_GML: writes all of the game's GML to a file (see the top of this file). Call before the assets are used.
pub fn dump_gml(assets: &gm8exe::GameAssets) {
    use gm8exe::asset::CodeAction;
    use std::io::Write;
    let Some(path) = std::env::var_os("GM8DEV_DUMP_GML") else { return };
    fn actions(out: &mut Vec<u8>, actions: &[CodeAction]) {
        for (i, action) in actions.iter().enumerate() {
            let _ = writeln!(
                out,
                "  -- action {} (lib {}, id {}, kind {}, applies to {}{}{}){}",
                i,
                action.lib_id,
                action.id,
                action.action_kind,
                action.applies_to,
                if action.is_relative { ", relative" } else { "" },
                if action.invert_condition { ", not" } else { "" },
                if action.fn_name.0.is_empty() { String::new() } else { format!(" {}", action.fn_name) },
            );
            for param in action.param_strings.iter().take(action.param_count).filter(|p| !p.0.is_empty()) {
                out.extend_from_slice(&param.0);
                out.push(b'\n');
            }
        }
    }
    let mut out = Vec::new();
    for (i, script) in assets.scripts.iter().enumerate() {
        if let Some(script) = script {
            let _ = writeln!(out, "==== script {} {}", i, script.name);
            out.extend_from_slice(&script.source.0);
            out.push(b'\n');
        }
    }
    for (i, object) in assets.objects.iter().enumerate() {
        if let Some(object) = object {
            let _ = writeln!(out, "==== object {} {} (parent {})", i, object.name, object.parent_index);
            for (event_type, events) in object.events.iter().enumerate() {
                for (event_number, list) in events {
                    let _ = writeln!(out, "--- event {} {}", event_type, event_number);
                    actions(&mut out, list);
                }
            }
        }
    }
    for (i, timeline) in assets.timelines.iter().enumerate() {
        if let Some(timeline) = timeline {
            let _ = writeln!(out, "==== timeline {} {}", i, timeline.name);
            for (moment, list) in &timeline.moments {
                let _ = writeln!(out, "--- moment {}", moment);
                actions(&mut out, list);
            }
        }
    }
    for (i, room) in assets.rooms.iter().enumerate() {
        if let Some(room) = room {
            let _ = writeln!(out, "==== room {} {}", i, room.name);
            out.extend_from_slice(&room.creation_code.0);
            out.push(b'\n');
            // Where each object's instances are, to find places to test (blocks and other common ones counted only)
            let mut placed: BTreeMap<i32, Vec<(i32, i32)>> = BTreeMap::new();
            for instance in room.instances.iter() {
                placed.entry(instance.object).or_default().push((instance.x, instance.y));
            }
            for (object, spots) in placed {
                let name = assets.objects.get(object as usize).and_then(|o| o.as_ref()).map_or("?".into(), |o| {
                    String::from_utf8_lossy(&o.name.0).into_owned()
                });
                if spots.len() > 8 {
                    let _ = writeln!(out, "--- placed {} x{}", name, spots.len());
                } else {
                    let _ = writeln!(out, "--- placed {} at {:?}", name, spots);
                }
            }
            for instance in room.instances.iter().filter(|inst| !inst.creation_code.0.is_empty()) {
                let _ = writeln!(
                    out,
                    "--- instance {} (object {}) at {}, {}",
                    instance.id, instance.object, instance.x, instance.y
                );
                out.extend_from_slice(&instance.creation_code.0);
                out.push(b'\n');
            }
        }
    }
    for (i, sound) in assets.sounds.iter().enumerate() {
        if let Some(sound) = sound {
            let _ = writeln!(
                out,
                "==== sound {} {} kind {} ext {} source {} bytes {} volume {} pan {} preload {} {} {}",
                i,
                String::from_utf8_lossy(&sound.name.0),
                sound.kind as u32,
                String::from_utf8_lossy(&sound.extension.0),
                String::from_utf8_lossy(&sound.source.0),
                sound.data.as_ref().map_or(0, |d| d.len()),
                sound.volume,
                sound.pan,
                sound.preload,
                // A WAV file's format: tag (1 PCM, 2 MS ADPCM, 0x11 IMA ADPCM, 0x55 MP3...), channels, rate and bits
                sound.data.as_ref().and_then(|d| d.windows(4).position(|w| w == b"fmt ").map(|at| (d, at + 8))).filter(|(d, at)| d.len() >= at + 16).map_or(String::new(), |(d, at)| {
                    let u16_at = |i: usize| u16::from_le_bytes([d[at + i], d[at + i + 1]]);
                    let rate = u32::from_le_bytes([d[at + 4], d[at + 5], d[at + 6], d[at + 7]]);
                    format!("fmt tag {:#x} ch {} rate {} bits {}", u16_at(0), u16_at(2), rate, u16_at(14))
                }),
                // What the ADPCM decoder makes of it: its length and loudest sample
                sound.data.as_ref().and_then(|d| crate::game::audio::adpcm::to_pcm_wav(d)).map_or(String::new(), |pcm| {
                    let peak = pcm.get(44..).unwrap_or_default().chunks_exact(2).map(|s| i16::from_le_bytes([s[0], s[1]]).unsigned_abs()).max().unwrap_or(0);
                    format!("-> pcm {} bytes, peak {}", pcm.len(), peak)
                }),
            );
        }
    }
    let _ = writeln!(out, "==== room order {:?}", assets.room_order);
    match std::fs::write(&path, out) {
        Ok(()) => eprintln!("[devtest] wrote the game's GML to {}", PathBuf::from(&path).display()),
        Err(e) => eprintln!("[devtest] couldn't write the game's GML: {}", e),
    }
}
