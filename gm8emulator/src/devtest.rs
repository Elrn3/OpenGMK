//! Development-only test harness for compatibility checks (local patch, not upstream).
//!
//! Everything here is inert unless one of these environment variables is set:
//!   GM8DEV_SHOTS       comma-separated frame numbers to screenshot, e.g. "60,300,900"
//!   GM8DEV_SHOT_DIR    directory for the PNG files (default: current directory)
//!   GM8DEV_EXIT        exit the game after this many frames
//!   GM8DEV_KEYS        scripted input, comma-separated "FRAME:+VK" (press) / "FRAME:-VK" (release), VK as decimal
//!                      virtual-key code, e.g. "100:+16,104:-16" taps Shift at frame 100. Also "FRAME:@X;Y" moves
//!                      the mouse (window coordinates) and "FRAME:+M1" / "FRAME:-M1" presses / releases a mouse
//!                      button (1 left, 2 right, 3 middle)
//!   GM8DEV_DUMMY_DLLS  if set, every DLL call returns a dummy value instead of running the DLL
//!                      (simulates a platform such as Android where Windows DLLs cannot run)
//!   GM8DEV_LOG_AUDIO   if set, calls to audio DLLs (supersound etc.) are logged too
//!   GM8DEV_AUDIO_DUMP  file to write the mixed audio to (raw f32) instead of playing it

use crate::game::Game;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        OnceLock,
    },
};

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
        let Ok(frame) = frame.trim().parse::<u64>() else { continue };
        let action = action.trim();
        let input = if let Some(pos) = action.strip_prefix('@') {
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
fn log_audio_calls() -> bool {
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
    if let Some(events) = cfg.keys.get(&next) {
        for &input in events {
            match input {
                Input::Key(true, vk) => game.input.button_press(vk, true),
                Input::Key(false, vk) => game.input.button_release(vk, true),
                Input::Mouse(true, button) => game.input.mouse_press(button, true),
                Input::Mouse(false, button) => game.input.mouse_release(button, true),
                Input::MouseMove(x, y) => game.input.mouse_move_to((x, y)),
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
