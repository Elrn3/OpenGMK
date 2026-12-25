//! Bug reports (local change for the IWannaOpen port, not upstream): everything needed to find out later why a game
//! went wrong, saved while it's being played.
//!
//! Bugs that only show after a long time, or in some special state, are hard to see a second time. So while a game is
//! played, a recorder keeps what the player did since the start (every key and touch, with when it came in), what the
//! game was told that can differ between runs (the clock, random seeds, answers to pop-up boxes, whether a sound is
//! still playing), the small files it started with that aren't part of the game itself (its saves), and the last
//! seconds of its picture, sound and log. A report is a folder with all of that and the state the game is in then.
//! Played back with the same game (GM8DEV_REPLAY, see devtest.rs and scripts/replay-report.ps1), it does the same
//! again, up to the moment the report was saved.
//!
//! Nothing is sent anywhere: a report stays in its folder until the player takes it somewhere.
//!
//! What's in a report:
//! - report.txt: the game, the device, and how the game was doing
//! - screen.png: the picture at that moment; recent/: small pictures of the last seconds, named by frame
//! - sound.wav: the last seconds of what was heard
//! - state.txt: the game's instances and variables
//! - inputs.txt: what `replay` needs (see `Recorder::inputs`)
//! - log.txt: the last lines the emulator printed, and the last sounds played
//! - files.txt: the files and empty folders in the game's folder when it started; start/: its saves, as they were then
//! - registry.txt: the registry stand-in (see game/registry.rs), as it was then, if the game used it
//! - from the Android app: window.jpg, the game on the screen; device.txt, how the device is doing; memo.txt, what the
//!   player wrote about it

use crate::{
    game::{dialogs::Answer, registry, Game, GetAsset},
    gml::{datetime, Value},
    gms::vm::Var,
    instance::{Field, Instance, InstanceState},
};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    fmt::Write as _,
    fs,
    io::{self, Write as _},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicI16, AtomicU32, AtomicU64, AtomicUsize, Ordering},
        Arc, Mutex, MutexGuard, OnceLock,
    },
    thread::JoinHandle,
    time::{Duration, Instant, SystemTime},
};
use udon::source::{ChannelCount, Sample, SampleRate, Source};

/// How much of the sound is kept
const SOUND_SECONDS: usize = 20;
/// How many pictures of the last seconds are kept, how many are taken a second, and how wide they are at most
const PICTURES: usize = 60;
const PICTURES_PER_SECOND: u32 = 5;
const PICTURE_WIDTH: u32 = 400;
/// How many log lines, sounds and frame times are kept
const LOG_LINES: usize = 500;
const SOUND_LINES: usize = 300;
const FRAME_TIMES: usize = 600;
/// The largest file, and the most altogether, that's kept from the game's folder when the game starts
const START_FILE: u64 = 1 << 20;
const START_FILES: u64 = 8 << 20;
/// The recording of what the player did stops at this size (many hours of play)
const INPUTS: usize = 48 << 20;
/// How often (in frames) the game's state is summed up in the recording, to tell where a replay goes another way
const CHECK_EVERY: u64 = 50;

/// What a front end tells about itself and the game
#[derive(Clone, Default)]
pub struct Settings {
    /// The folder reports go in, each in a folder of its own
    pub dir: PathBuf,
    /// The game's name, for the report's name
    pub game: String,
    /// Lines about the app and the device
    pub about: String,
    /// When the game had been unpacked, if that's known: the files in its folder that changed later are taken for its
    /// saves. Without it, that's worked out from the files' times (see `unpacked_by`).
    pub unpacked: Option<SystemTime>,
    /// Files that are saves even if they're older than that: they came from another device
    pub known_saves: Vec<PathBuf>,
}

/// What can differ between runs when a game starts
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Start {
    /// The local time in nanoseconds
    pub clock: u128,
    /// How many minutes that's ahead of UTC, if the game can see that
    pub zone: i32,
    /// The random seed
    pub seed: i32,
}

/// A game that's being played, as far as reports have to know it
pub trait Playing {
    /// How many frames it wants to do in a second
    fn speed(&self) -> u32;
    /// A sum over what's going on in the game, to tell where a replay goes another way
    fn sum(&self) -> u64;
    /// Its picture: the size, and red, green, blue and alpha of every pixel
    fn screen(&mut self) -> (u32, u32, Box<[u8]>);
    /// Starts to make a small copy of the picture, and gives the last one that was started
    fn start_snapshot(&mut self, max_width: u32);
    fn take_snapshot(&mut self) -> Option<(u32, u32, Box<[u8]>)>;
    /// How it's doing in a few lines, and everything there is to say about it
    fn describe(&mut self) -> String;
    fn describe_state(&mut self) -> String;
    /// What one of its own sounds is called
    fn sound_name(&self, id: i64) -> Option<String>;
}

/// Something the player did, as the game gets it
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    /// A key, as a virtual-key code
    KeyDown(u8),
    KeyUp(u8),
    /// The mouse, in the game's own pixels
    MouseMove(i32, i32),
    MouseDown(i8),
    MouseUp(i8),
    WheelUp,
    WheelDown,
    /// The size of the window
    Resize(u32, u32),
    /// The window's close button
    Close,
}

struct Picture {
    frame: u64,
    width: u32,
    height: u32,
    /// 5 bits of red, 6 of green and 5 of blue
    pixels: Vec<u16>,
}

struct SoundLine {
    frame: u64,
    what: &'static str,
    /// One of the game's own sounds (rather than one of a DLL stand-in, or a GameMaker: Studio voice)
    own: bool,
    id: i64,
}

/// The game's folder as it was when the game started
#[derive(Default)]
struct StartFiles {
    /// Its saves: where they are in the folder, and what was in them
    saves: Vec<(PathBuf, Vec<u8>)>,
    /// Every file with its size and time, for files.txt
    list: String,
}

struct Recorder {
    settings: Settings,
    /// The game's exe, and which game it is: its name, size and a sum over parts of it
    exe: PathBuf,
    identity: String,
    started: Instant,
    /// Input polls (`Game::process_window_events`) and frames so far
    polls: u64,
    frames: u64,
    /// What a replay needs, one line each:
    /// - `H clock N`, `H seed N`: the clock (in nanoseconds) and the random seed when the game started; `H zone N`: how
    ///   many minutes the clock is ahead of UTC
    /// - `P poll frame input...`: what the player did, by the input poll it came in with
    /// - `R seed`: what randomize made the seed
    /// - `A button text`: the answer to a pop-up box, the text in hexadecimal
    /// - `V call value`: an answer (see `live`) that differs from the last one to the same question
    /// - `C frame sum`: a sum over the game's state after a frame
    /// - `E poll frame`: where the report was saved; ` stopped` after it if the game stopped in the frame after that
    inputs: String,
    /// Whether there was too much for `inputs`
    full: bool,
    live_calls: u64,
    live_answers: HashMap<(&'static str, i64), f64>,
    log: VecDeque<String>,
    sounds: VecDeque<SoundLine>,
    /// How long the last frames took, from one to the next, in microseconds
    frame_times: VecDeque<u32>,
    last_frame: Option<Instant>,
    pictures: VecDeque<Arc<Picture>>,
    picture_frame: u64,
    start_files: Option<JoinHandle<StartFiles>>,
    files: Arc<StartFiles>,
    replay: Option<Replay>,
}

/// A report being played back
struct Replay {
    /// Whether the report is from Android
    android: bool,
    start: Start,
    polls: VecDeque<(u64, Vec<Input>)>,
    seeds: VecDeque<i32>,
    answers: VecDeque<Answer>,
    live: VecDeque<(u64, f64)>,
    checks: VecDeque<(u64, u64)>,
    /// The input poll and the frame it ends at
    end: Option<(u64, u64)>,
    /// Whether the report was saved in the middle of its last frame, because the game stopped there
    stopped: bool,
    checked: u64,
    different: u64,
    first_different: Option<u64>,
}

static ON: AtomicBool = AtomicBool::new(false);
static RECORDER: Mutex<Option<Recorder>> = Mutex::new(None);
static REQUESTED: AtomicBool = AtomicBool::new(false);
static SAVED: Mutex<VecDeque<Result<PathBuf, String>>> = Mutex::new(VecDeque::new());
/// Reports being written while the game goes on
static WRITING: Mutex<Vec<JoinHandle<()>>> = Mutex::new(Vec::new());

fn recorder() -> Option<MutexGuard<'static, Option<Recorder>>> {
    if !ON.load(Ordering::Relaxed) {
        return None
    }
    Some(RECORDER.lock().unwrap_or_else(|e| e.into_inner())).filter(|r| r.is_some())
}

/// Runs `f` with the recorder, if there is one
fn with<T>(f: impl FnOnce(&mut Recorder) -> T) -> Option<T> {
    recorder().and_then(|mut guard| guard.as_mut().map(f))
}

/// Starts recording for the game in `exe`. Call before the game is launched.
pub fn enable(mut settings: Settings, exe: &Path, data: &[u8]) {
    let folder = exe.parent().map(Path::to_path_buf).unwrap_or_default();
    let (exe_path, unpacked, dir) = (exe.to_path_buf(), settings.unpacked, settings.dir.clone());
    let known_saves = std::mem::take(&mut settings.known_saves);
    let start_files = std::thread::Builder::new()
        .name("report-files".into())
        .spawn(move || {
            remove_parts(&dir);
            start_files(&folder, &exe_path, unpacked, &known_saves)
        })
        .ok();
    let recorder = Recorder {
        settings,
        exe: exe.to_path_buf(),
        identity: identify(exe, data),
        started: Instant::now(),
        polls: 0,
        frames: 0,
        inputs: String::new(),
        full: false,
        live_calls: 0,
        live_answers: HashMap::new(),
        log: VecDeque::new(),
        sounds: VecDeque::new(),
        frame_times: VecDeque::new(),
        last_frame: None,
        pictures: VecDeque::new(),
        picture_frame: 0,
        start_files,
        files: Default::default(),
        replay: None,
    };
    *RECORDER.lock().unwrap_or_else(|e| e.into_inner()) = Some(recorder);
    ON.store(true, Ordering::SeqCst);
}

/// Plays the report in `dir` back from when the game starts. Call after `enable`.
pub fn replay(dir: &Path) -> Result<(), String> {
    let path = dir.join("inputs.txt");
    let text = fs::read_to_string(&path).map_err(|e| format!("can't read {}: {}", path.display(), e))?;
    let replay = Replay::parse(&text)?;
    with(|r| r.replay = Some(replay)).ok_or_else(|| "nothing is being recorded".into())
}

/// Whether a report is being played back
pub fn replaying() -> bool {
    with(|r| r.replay.is_some()).unwrap_or(false)
}

/// The system to answer the game's questions about it with: the one this runs on, or in a replay the one the report
/// is from
pub fn os() -> &'static str {
    let android = || with(|r| r.replay.as_ref().map_or(false, |replay| replay.android)).unwrap_or(false);
    if crate::devtest::as_android() || android() {
        "android"
    } else {
        std::env::consts::OS
    }
}

/// Whether a report from another system is being played back
pub fn from_elsewhere() -> bool {
    os() != std::env::consts::OS
}

/// Whether a report is being played back that has no more input in it, so that waiting for a key would take forever
pub fn replay_ran_out() -> bool {
    with(|r| {
        let polls = r.polls;
        r.replay.as_ref().map_or(false, |replay| {
            replay.polls.is_empty() && replay.end.map_or(true, |(end, _)| polls >= end)
        })
    })
    .unwrap_or(false)
}

/// Asks for a report, which the game's thread saves once it's done with the frame it's on (see `take_saved`)
pub fn request() {
    REQUESTED.store(true, Ordering::SeqCst);
}

/// The next report that was saved, or why it couldn't be, once each
pub fn take_saved() -> Option<Result<PathBuf, String>> {
    SAVED.lock().unwrap_or_else(|e| e.into_inner()).pop_front()
}

/// A line the emulator printed
pub fn log_line(line: &str) {
    with(|r| {
        if r.log.len() >= LOG_LINES {
            r.log.pop_front();
        }
        let mut entry = format!("f{} {}", r.frames, line);
        if entry.len() > 2000 {
            let cut = (0..=2000).rev().find(|&i| entry.is_char_boundary(i)).unwrap_or(0);
            entry.truncate(cut);
        }
        r.log.push_back(entry);
    });
}

/// A sound was played or stopped. `own` for one of the game's own sounds.
pub fn sound(what: &'static str, own: bool, id: i64) {
    with(|r| {
        if r.sounds.len() >= SOUND_LINES {
            r.sounds.pop_front();
        }
        let frame = r.frames + 1;
        r.sounds.push_back(SoundLine { frame, what, own, id });
    });
}

impl Recorder {
    /// Adds a line to `inputs`
    fn note(&mut self, line: std::fmt::Arguments) {
        if self.inputs.len() < INPUTS {
            let _ = self.inputs.write_fmt(line);
            self.inputs.push('\n');
        } else {
            self.full = true;
        }
    }
}

/// The game is about to start with this, which is kept. In a replay, gives what it started with then.
pub fn begin_run(start: Start) -> Option<Start> {
    let os = os();
    with(|r| {
        if let Some(files) = r.start_files.take() {
            r.files = Arc::new(files.join().unwrap_or_default());
        }
        let replayed = r.replay.as_ref().map(|replay| replay.start);
        let Start { clock, zone, seed } = replayed.unwrap_or(start);
        r.note(format_args!("H os {}", os));
        r.note(format_args!("H clock {}", clock));
        if zone != 0 {
            r.note(format_args!("H zone {}", zone));
        }
        r.note(format_args!("H seed {}", seed));
        r.last_frame = Some(Instant::now());
        replayed
    })
    .flatten()
}

/// An input poll begins. In a replay, gives what the player did then; the window's own events don't count.
pub fn begin_poll() -> Option<Vec<Input>> {
    with(|r| {
        r.polls += 1;
        let poll = r.polls;
        r.replay.as_mut().map(|replay| match replay.polls.front() {
            Some((at, _)) if *at == poll => replay.polls.pop_front().map(|(_, inputs)| inputs).unwrap_or_default(),
            _ => Vec::new(),
        })
    })
    .flatten()
}

/// What the player did in this input poll, as the game got it
pub fn note_inputs(inputs: &[Input]) {
    if inputs.is_empty() {
        return
    }
    with(|r| {
        let mut line = format!("P {} {}", r.polls, r.frames + 1);
        // Only the last of several moves in a row counts
        for (i, input) in inputs.iter().enumerate() {
            let next_is_move = matches!(inputs.get(i + 1), Some(Input::MouseMove(..)));
            if !(matches!(input, Input::MouseMove(..)) && next_is_move) {
                line.push(' ');
                input.write(&mut line);
            }
        }
        r.note(format_args!("{}", line));
    });
}

/// The seed randomize made: kept, or in a replay replaced with the one it made then
pub fn random_seed(seed: i32) -> i32 {
    with(|r| {
        let seed = r.replay.as_mut().and_then(|replay| replay.seeds.pop_front()).unwrap_or(seed);
        r.note(format_args!("R {}", seed));
        seed
    })
    .unwrap_or(seed)
}

/// The player's answer to a pop-up box, which `ask` shows. In a replay the box isn't shown.
pub fn dialog_answer(ask: impl FnOnce() -> Answer) -> Answer {
    // (Not with the recorder locked: this can take a while)
    let replayed = with(|r| r.replay.as_mut().and_then(|replay| replay.answers.pop_front())).flatten();
    let answer = replayed.unwrap_or_else(ask);
    with(|r| {
        let text: String = answer.text.bytes().map(|b| format!("{:02x}", b)).collect();
        r.note(format_args!("A {} {}", answer.button, text));
    });
    waited();
    answer
}

/// An answer the game gets that depends on more than what it did before, such as whether a sound is still playing:
/// kept, or in a replay replaced with the one it got then. `question` and `id` say what it's about.
pub fn live(question: &'static str, id: i64, value: f64) -> f64 {
    with(|r| {
        r.live_calls += 1;
        let (call, key) = (r.live_calls, (question, id));
        let last = r.live_answers.get(&key).copied();
        let value = match r.replay.as_mut() {
            Some(replay) => match replay.live.front() {
                Some(&(at, value)) if at == call => {
                    replay.live.pop_front();
                    value
                },
                _ => last.unwrap_or(value),
            },
            None => value,
        };
        if last.map(f64::to_bits) != Some(value.to_bits()) {
            r.live_answers.insert(key, value);
            r.note(format_args!("V {} {:?}", call, value));
        }
        value
    })
    .unwrap_or(value)
}

/// The same for a yes or no
pub fn live_bool(question: &'static str, id: i64, value: bool) -> bool {
    live(question, id, if value { 1.0 } else { 0.0 }) != 0.0
}

/// A frame is done. Saves a report if one was asked for. In a replay, returns true once it's over.
pub fn after_frame(game: &mut dyn Playing) -> bool {
    if !ON.load(Ordering::Relaxed) {
        return false
    }
    // Look at the game before locking the recorder: anything here may print, which can end up in the log
    let every = u64::from((game.speed() / PICTURES_PER_SECOND).max(1));
    let Some((frame, take, checked)) = with(|r| {
        r.frames += 1;
        let now = Instant::now();
        if let Some(last) = r.last_frame.replace(now) {
            if r.frame_times.len() >= FRAME_TIMES {
                r.frame_times.pop_front();
            }
            r.frame_times.push_back(now.duration_since(last).as_micros().min(u32::MAX.into()) as u32);
        }
        (r.frames, r.frames % every == 0, r.frames % CHECK_EVERY == 0)
    }) else {
        return false
    };
    if take {
        if let Some((width, height, rgba)) = game.take_snapshot() {
            let pixels = rgba
                .chunks_exact(4)
                .map(|p| u16::from(p[0] >> 3) << 11 | u16::from(p[1] >> 2) << 5 | u16::from(p[2] >> 3))
                .collect();
            with(|r| {
                if r.pictures.len() >= PICTURES {
                    r.pictures.pop_front();
                }
                let frame = r.picture_frame;
                r.pictures.push_back(Arc::new(Picture { frame, width, height, pixels }));
            });
        }
        game.start_snapshot(PICTURE_WIDTH);
        with(|r| r.picture_frame = frame);
    }
    if checked {
        let sum = game.sum();
        with(|r| {
            r.note(format_args!("C {} {:x}", frame, sum));
            if let Some(replay) = &mut r.replay {
                replay.check(frame, sum);
            }
        });
    }
    let (over, stops_next) = with(|r| {
        let Some((end, stopped)) = r.replay.as_ref().and_then(|replay| Some((replay.end?.1, replay.stopped))) else {
            return (false, false)
        };
        (frame >= end, stopped && frame + 1 == end)
    })
    .unwrap_or_default();
    if stops_next {
        eprintln!("[replay] after frame {} comes the one the game stopped in", frame);
    }
    if over {
        with(|r| {
            if let Some(replay) = &r.replay {
                replay.print_result(frame, r.polls);
            }
        });
    }
    if REQUESTED.swap(false, Ordering::SeqCst) || over {
        let report = gather(Some(game), None);
        if over {
            save(report);
        } else {
            // The files are written on the side, so that the game goes on
            if let Ok(thread) = std::thread::Builder::new().name("report".into()).spawn(move || save(report)) {
                WRITING.lock().unwrap_or_else(|e| e.into_inner()).push(thread);
            }
        }
        waited();
    }
    over
}

/// The game goes on after something that isn't part of a frame, such as the player being in the app's menu: the time
/// it took isn't a slow frame
pub fn waited() {
    with(|r| r.last_frame = Some(Instant::now()));
}

/// The game is over: waits for the reports that are still being written
pub fn end_run() {
    let threads = std::mem::take(&mut *WRITING.lock().unwrap_or_else(|e| e.into_inner()));
    threads.into_iter().for_each(|thread| drop(thread.join()));
}

/// Saves a report now, on this thread, because the game stopped with this error
pub fn save_after_error(game: &mut dyn Playing, error: &str) {
    if ON.load(Ordering::Relaxed) {
        // The last lines printed may still be on their way to the log
        std::thread::sleep(Duration::from_millis(100));
        save(gather(Some(game), Some(error)));
    }
}

/// Saves a report now, on this thread, without the state of the game, which crashed
pub fn save_without_game(reason: &str) {
    if ON.load(Ordering::Relaxed) {
        REQUESTED.store(false, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(100));
        save(gather(None, Some(reason)));
    }
}

/// If the game still hasn't saved the report that `request` asked for, saves one without the state of the game, for
/// this reason: it hangs, or is waiting for something
pub fn stop_waiting(reason: &str) {
    if ON.load(Ordering::Relaxed) && REQUESTED.swap(false, Ordering::SeqCst) {
        save(gather(None, Some(reason)));
    }
}

impl Input {
    fn write(&self, out: &mut String) {
        let _ = match *self {
            Self::KeyDown(vk) => write!(out, "d{}", vk),
            Self::KeyUp(vk) => write!(out, "u{}", vk),
            Self::MouseMove(x, y) => write!(out, "m{},{}", x, y),
            Self::MouseDown(button) => write!(out, "b{}", button),
            Self::MouseUp(button) => write!(out, "r{}", button),
            Self::WheelUp => write!(out, "w1"),
            Self::WheelDown => write!(out, "w-1"),
            Self::Resize(w, h) => write!(out, "s{},{}", w, h),
            Self::Close => write!(out, "x"),
        };
    }

    fn parse(text: &str) -> Option<Self> {
        fn pair<T: std::str::FromStr>(text: &str) -> Option<(T, T)> {
            let (a, b) = text.split_once(',')?;
            Some((a.parse().ok()?, b.parse().ok()?))
        }
        let (kind, rest) = (text.get(..1)?, text.get(1..)?);
        Some(match kind {
            "d" => Self::KeyDown(rest.parse().ok()?),
            "u" => Self::KeyUp(rest.parse().ok()?),
            "m" => pair(rest).map(|(x, y)| Self::MouseMove(x, y))?,
            "b" => Self::MouseDown(rest.parse().ok()?),
            "r" => Self::MouseUp(rest.parse().ok()?),
            "w" => if rest == "1" { Self::WheelUp } else { Self::WheelDown },
            "s" => pair(rest).map(|(w, h)| Self::Resize(w, h))?,
            "x" => Self::Close,
            _ => return None,
        })
    }
}

impl Replay {
    fn parse(text: &str) -> Result<Self, String> {
        let mut replay = Self {
            android: false,
            start: Start { clock: 0, zone: 0, seed: 0 },
            polls: VecDeque::new(),
            seeds: VecDeque::new(),
            answers: VecDeque::new(),
            live: VecDeque::new(),
            checks: VecDeque::new(),
            end: None,
            stopped: false,
            checked: 0,
            different: 0,
            first_different: None,
        };
        for (number, line) in text.lines().enumerate() {
            let parsed = (|| {
                let mut words = line.split(' ');
                match words.next()? {
                    "H" => match (words.next()?, words.next()?) {
                        ("os", value) => replay.android = value == "android",
                        ("clock", value) => replay.start.clock = value.parse().ok()?,
                        ("zone", value) => replay.start.zone = value.parse().ok()?,
                        ("seed", value) => replay.start.seed = value.parse().ok()?,
                        _ => (),
                    },
                    "P" => {
                        let poll = words.next()?.parse().ok()?;
                        words.next()?; // the frame, only for people
                        replay.polls.push_back((poll, words.map(Input::parse).collect::<Option<_>>()?));
                    },
                    "R" => replay.seeds.push_back(words.next()?.parse().ok()?),
                    "A" => {
                        let button = words.next()?.parse().ok()?;
                        let hex = words.next().unwrap_or_default();
                        let bytes = (0..hex.len() / 2).map(|i| u8::from_str_radix(hex.get(i * 2..i * 2 + 2)?, 16).ok());
                        let text = String::from_utf8(bytes.collect::<Option<_>>()?).ok()?;
                        replay.answers.push_back(Answer { button, text });
                    },
                    "V" => replay.live.push_back((words.next()?.parse().ok()?, words.next()?.parse().ok()?)),
                    "C" => {
                        let frame = words.next()?.parse().ok()?;
                        replay.checks.push_back((frame, u64::from_str_radix(words.next()?, 16).ok()?));
                    },
                    "E" => {
                        let (poll, frame) = (words.next()?.parse().ok()?, words.next()?.parse::<u64>().ok()?);
                        // (The frame it stopped in wasn't counted yet)
                        replay.stopped = words.next() == Some("stopped");
                        replay.end = Some((poll, frame + u64::from(replay.stopped)));
                    },
                    _ => (),
                }
                Some(())
            })();
            parsed.ok_or_else(|| format!("line {} of inputs.txt can't be read: {}", number + 1, line))?;
        }
        Ok(replay)
    }

    /// Compares the game's state after a frame with the recording's
    fn check(&mut self, frame: u64, sum: u64) {
        while self.checks.front().map_or(false, |&(at, _)| at < frame) {
            self.checks.pop_front();
        }
        if let Some((_, expected)) = self.checks.pop_front().filter(|&(at, _)| at == frame) {
            self.checked += 1;
            if sum != expected {
                self.different += 1;
                if self.first_different.is_none() {
                    self.first_different = Some(frame);
                    eprintln!("[replay] the game isn't as it was in the report any more, by frame {}", frame);
                }
            }
        }
    }

    fn print_result(&self, frame: u64, poll: u64) {
        let as_before = self.end.map_or(true, |(at, _)| at == poll);
        eprintln!(
            "[replay] done at frame {} ({} input polls{}): {} of {} checks differ{}",
            frame,
            poll,
            if as_before { String::new() } else { format!(", not {}", self.end.map_or(0, |(at, _)| at)) },
            self.different,
            self.checked,
            self.first_different.map_or(String::new(), |frame| format!(", from frame {}", frame)),
        );
    }
}

/// FNV-1a, a simple sum over some bytes
fn sum_up(sum: u64, bytes: &[u8]) -> u64 {
    bytes.iter().fold(sum, |sum, &b| (sum ^ u64::from(b)).wrapping_mul(0x100_0000_01B3))
}

const SUM_START: u64 = 0xCBF2_9CE4_8422_2325;

/// A sum over what's going on in the game: the room, the random seed, and where the instances are (to 1/64 of a pixel,
/// as sines and such can differ in their last digit between devices)
fn state_sum(game: &Game) -> u64 {
    let mut sum = SUM_START;
    let mut add = |value: i64| sum = sum_up(sum, &value.to_le_bytes());
    add(game.room.id.into());
    add(game.rand.seed().into());
    let list = &game.room.instance_list;
    let mut iter = list.iter_by_drawing();
    while let Some(handle) = iter.next(list) {
        let instance = list.get(handle);
        add(instance.id.get().into());
        add(instance.object_index.get().into());
        add((instance.x.get().into_inner() * 64.0).round() as i64);
        add((instance.y.get().into_inner() * 64.0).round() as i64);
    }
    sum
}

/// Which game this is: the exe's name and size, and a sum over its first and last megabyte (or those of its data.win)
fn identify(exe: &Path, data: &[u8]) -> String {
    const PART: usize = 1 << 20;
    let sum = |data: &[u8]| {
        let sum = sum_up(SUM_START, &data[..data.len().min(PART)]);
        sum_up(sum, &data[data.len().saturating_sub(PART)..])
    };
    let name = exe.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut text = format!("{} ({} bytes, {:016x})", name, data.len(), sum(data));
    if let Some(size) = exe.parent().and_then(|dir| fs::metadata(dir.join("data.win")).ok()).map(|m| m.len()) {
        let _ = write!(text, " + data.win ({} bytes)", size);
    }
    text
}

/// When the last of the game's own files had been written, going by the times and sizes of all files in its folder. A
/// game's files are written one after the other when it's unpacked, so what comes after a pause (longer than it takes
/// to write that file on a slow device) is from the game itself, even if it was played right away. (The app has the
/// same rule for exporting saves: see SaveFiles.java.)
fn unpacked_by(exe: SystemTime, files: impl Iterator<Item = (SystemTime, u64)>) -> SystemTime {
    const PAUSE: Duration = Duration::from_secs(1);
    const BYTES_PER_MS: u64 = 2000;
    let mut later: Vec<(SystemTime, u64)> = files.filter(|&(time, _)| time > exe).collect();
    later.sort_unstable();
    let mut last = exe;
    for (time, size) in later {
        let longest = PAUSE + Duration::from_millis(size / BYTES_PER_MS);
        if time.duration_since(last).map_or(false, |pause| pause > longest) {
            break
        }
        last = time;
    }
    last
}

/// Looks through the game's folder, and reads the small files that changed after the game was unpacked, or are known to
/// be saves, newest first
fn start_files(folder: &Path, exe: &Path, unpacked: Option<SystemTime>, known: &[PathBuf]) -> StartFiles {
    const MOST_FILES: usize = 20_000;
    let exe_time = fs::metadata(exe).and_then(|m| m.modified()).ok();
    let mut files: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
    let mut empty_folders = Vec::new();
    let mut folders = vec![PathBuf::new()];
    while let Some(place) = folders.pop() {
        let Ok(entries) = fs::read_dir(folder.join(&place)) else { continue };
        let entries: Vec<_> = entries.flatten().collect();
        if entries.is_empty() {
            empty_folders.push(place.clone());
        }
        for entry in entries {
            let (path, Ok(info)) = (place.join(entry.file_name()), entry.metadata()) else { continue };
            if info.is_dir() {
                folders.push(path);
            } else if files.len() < MOST_FILES {
                files.push((path, info.len(), info.modified().unwrap_or(SystemTime::UNIX_EPOCH)));
            }
        }
    }
    files.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
    let unpacked = match (unpacked, exe_time) {
        // (An exe that's newer was unpacked again later, from a self-extracting exe)
        (Some(unpacked), exe_time) if exe_time.map_or(true, |exe_time| exe_time <= unpacked) => unpacked,
        (_, Some(exe_time)) => unpacked_by(exe_time, files.iter().map(|&(_, size, time)| (time, size))),
        _ => return Default::default(),
    };
    let (mut result, mut total) = (StartFiles::default(), 0);
    for (path, size, time) in files {
        let later = time > unpacked || known.contains(&folder.join(&path));
        let seconds = time.duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let mut kept = false;
        if later && size <= START_FILE && total + size <= START_FILES {
            if let Ok(data) = fs::read(folder.join(&path)) {
                total += size;
                result.saves.push((path.clone(), data));
                kept = true;
            }
        }
        let mark = if kept { '*' } else if later { '+' } else { ' ' };
        let _ = writeln!(result.list, "{} {:>12} {} {}", mark, size, seconds, path.display());
    }
    // A game can tell whether a folder is there
    for path in empty_folders {
        let _ = writeln!(result.list, "  {:>12} 0 {}/", 0, path.display());
    }
    result
}

// Sound: the last seconds of what's sent to the speakers, kept as it goes by on the audio thread

struct SoundRing {
    samples: Box<[AtomicI16]>,
    /// Samples written since the start; the next one goes at this, wrapped around
    written: AtomicU64,
    rate: u32,
    channels: u32,
}

static SOUND: OnceLock<SoundRing> = OnceLock::new();
/// The loudest sample so far (as the bits of an f32), and how many were too loud and got cut off
static PEAK: AtomicU32 = AtomicU32::new(0);
static CLIPPED: AtomicU64 = AtomicU64::new(0);
/// How many sounds are being mixed: the game's own, its music, and those of DLL stand-ins and GameMaker: Studio
static VOICES: [AtomicUsize; 3] = [AtomicUsize::new(0), AtomicUsize::new(0), AtomicUsize::new(0)];

pub fn set_voices(own: usize, music: bool, others: usize) {
    for (slot, count) in VOICES.iter().zip([own, usize::from(music), others]) {
        slot.store(count, Ordering::Relaxed);
    }
}

/// Keeps the last seconds of what `inner` gives, for reports
pub struct SoundTap<S>(S);

impl<S: Source> SoundTap<S> {
    pub fn new(inner: S) -> Self {
        if ON.load(Ordering::Relaxed) {
            let (rate, channels) = (u32::from(inner.sample_rate()), u32::from(inner.channel_count().get()));
            SOUND.get_or_init(|| SoundRing {
                samples: (0..rate as usize * channels as usize * SOUND_SECONDS).map(|_| AtomicI16::new(0)).collect(),
                written: AtomicU64::new(0),
                rate,
                channels,
            });
        }
        Self(inner)
    }
}

impl<S: Source> Source for SoundTap<S> {
    fn channel_count(&self) -> ChannelCount {
        self.0.channel_count()
    }

    fn sample_rate(&self) -> SampleRate {
        self.0.sample_rate()
    }

    fn write_samples(&mut self, buffer: &mut [Sample]) -> usize {
        let count = self.0.write_samples(buffer);
        let Some(ring) = SOUND.get().filter(|ring| !ring.samples.is_empty()) else { return count };
        let written = ring.written.load(Ordering::Relaxed);
        let mut at = (written % ring.samples.len() as u64) as usize;
        let (mut peak, mut clipped) = (f32::from_bits(PEAK.load(Ordering::Relaxed)), 0);
        for &sample in &buffer[..count] {
            peak = peak.max(sample.abs());
            clipped += u64::from(sample.abs() > 1.0);
            ring.samples[at].store((sample.clamp(-1.0, 1.0) * 32767.0) as i16, Ordering::Relaxed);
            at += 1;
            if at == ring.samples.len() {
                at = 0;
            }
        }
        ring.written.store(written + count as u64, Ordering::Release);
        PEAK.store(peak.to_bits(), Ordering::Relaxed);
        if clipped > 0 {
            CLIPPED.fetch_add(clipped, Ordering::Relaxed);
        }
        count
    }

    fn reset(&mut self) {
        self.0.reset()
    }
}

/// The last seconds of sound as a WAV file
fn sound_wav() -> Option<Vec<u8>> {
    let ring = SOUND.get().filter(|ring| !ring.samples.is_empty())?;
    let written = ring.written.load(Ordering::Acquire);
    let len = ring.samples.len() as u64;
    let count = written.min(len);
    let size = count as u32 * 2;
    let mut wav = Vec::with_capacity(44 + size as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + size).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0"); // 16 bytes of format, PCM
    wav.extend_from_slice(&(ring.channels as u16).to_le_bytes());
    wav.extend_from_slice(&ring.rate.to_le_bytes());
    wav.extend_from_slice(&(ring.rate * ring.channels * 2).to_le_bytes());
    wav.extend_from_slice(&(ring.channels as u16 * 2).to_le_bytes());
    wav.extend_from_slice(b"\x10\0data"); // 16 bits
    wav.extend_from_slice(&size.to_le_bytes());
    for i in written - count..written {
        wav.extend_from_slice(&ring.samples[(i % len) as usize].load(Ordering::Relaxed).to_le_bytes());
    }
    Some(wav)
}

// Putting a report together

enum Content {
    Bytes(Vec<u8>),
    /// The width, height and RGBA pixels of a picture
    Picture(u32, u32, Box<[u8]>),
    Small(Arc<Picture>),
    Saves(Arc<StartFiles>),
}

struct Report {
    dir: PathBuf,
    name: String,
    /// The game's name as it is in `name`, if this is about an error
    error_in: Option<String>,
    files: Vec<(String, Content)>,
}

/// Collects everything for a report. `game` is only there if it can be looked at. With `error`, it's the game that
/// went wrong rather than the player who asked.
fn gather(mut game: Option<&mut dyn Playing>, error: Option<&str>) -> Report {
    let screen = game.as_deref_mut().map(|game| {
        let (w, h, mut rgba) = game.screen();
        // The window shows the picture without its transparency
        rgba.chunks_exact_mut(4).for_each(|pixel| pixel[3] = 255);
        (w, h, rgba)
    });
    let state = game.as_deref_mut().map(|game| game.describe_state());
    let how_it_goes = game.as_deref_mut().map(|game| game.describe()).unwrap_or_default();
    let names = |id: i64| game.as_deref()?.sound_name(id);
    let now = datetime::now_as_nanos();
    let report = with(|r| {
        let mut files = Vec::new();
        let mut inputs = r.inputs.clone();
        let _ = writeln!(inputs, "E {} {}{}", r.polls, r.frames, if error.is_some() { " stopped" } else { "" });

        let mut text = String::new();
        let _ = writeln!(text, "game: {}", r.settings.game);
        let _ = writeln!(text, "time: {}", date_text(now, ['-', '-', ' ', ':', ':']));
        if let Some(error) = error {
            let _ = writeln!(text, "error: {}", error.replace('\n', " / "));
        }
        let played = r.started.elapsed().as_secs();
        let _ = writeln!(text, "played: {}:{:02}:{:02}, {} frames", played / 3600, played / 60 % 60, played % 60, r.frames);
        let _ = writeln!(text, "exe: {}", r.identity);
        let _ = writeln!(text, "path: {}", r.exe.display());
        let _ = writeln!(text, "emulator: gm8emulator {} for {}", env!("CARGO_PKG_VERSION"), std::env::consts::ARCH);
        text.push_str(r.settings.about.trim_end());
        text.push_str("\n\n");
        text.push_str(&how_it_goes);
        let _ = writeln!(text, "{}", describe_frame_times(&r.frame_times));
        let _ = writeln!(text, "{}", describe_sound());
        if let Some(memory) = memory_text() {
            let _ = writeln!(text, "memory: {}", memory);
        }
        if r.full {
            let _ = writeln!(text, "inputs.txt isn't complete: there was too much to keep");
        }
        files.push(("report.txt".into(), Content::Bytes(text.into_bytes())));
        if let Some((w, h, rgba)) = screen {
            files.push(("screen.png".into(), Content::Picture(w, h, rgba)));
        }
        if let Some(state) = state {
            files.push(("state.txt".into(), Content::Bytes(state.into_bytes())));
        }
        files.push(("inputs.txt".into(), Content::Bytes(inputs.into_bytes())));

        let mut log = r.log.iter().fold(String::new(), |mut log, line| {
            log.push_str(line);
            log.push('\n');
            log
        });
        log.push_str("\n-- sounds --\n");
        for SoundLine { frame, what, own, id } in &r.sounds {
            let name = if *own { names(*id) } else { None };
            let _ = writeln!(log, "f{} {} {}{}", frame, what, id, name.map_or(String::new(), |n| format!(" {}", n)));
        }
        files.push(("log.txt".into(), Content::Bytes(log.into_bytes())));
        files.push(("files.txt".into(), Content::Bytes(r.files.list.clone().into_bytes())));
        files.push(("start".into(), Content::Saves(r.files.clone())));
        if let Some(registry) = registry::at_start() {
            files.push(("registry.txt".into(), Content::Bytes(registry)));
        }
        files.extend(r.pictures.iter().map(|p| (format!("recent/{:07}.png", p.frame), Content::Small(p.clone()))));

        // (Letters that some file systems don't allow in names)
        let game_name: String = r
            .settings
            .game
            .chars()
            .map(|c| if c.is_control() || "\\/:*?\"<>|".contains(c) { '_' } else { c })
            .take(60)
            .collect();
        let game_name = game_name.trim().to_string();
        let mark = if error.is_some() { ERROR_MARK } else { "" };
        let name = format!("{} {}{}", date_text(now, ['-', '-', ' ', '.', '.']), game_name, mark);
        Report { dir: r.settings.dir.clone(), name, error_in: error.map(|_| game_name), files }
    });
    let mut report = report.unwrap_or_else(|| Report {
        dir: PathBuf::new(),
        name: String::new(),
        error_in: None,
        files: Vec::new(),
    });
    if let Some(wav) = sound_wav() {
        report.files.push(("sound.wav".into(), Content::Bytes(wav)));
    }
    report
}

/// How many reports are kept that were saved because a game stopped with an error, for each game. A game that does that
/// every time would fill the device up otherwise.
const ERROR_REPORTS: usize = 3;
const ERROR_MARK: &str = " (error)";
/// At the end of a report's name until it's complete, so that no front end takes half a report for a whole one
const PART_MARK: &str = ".part";

/// Deletes the oldest of a game's reports with an error, if there are too many
fn thin_out(dir: &Path, game_name: &str) {
    let ending = format!(" {}{}", game_name, ERROR_MARK);
    let Ok(entries) = fs::read_dir(dir) else { return };
    // The date comes first in their names
    let mut names: Vec<String> = entries.flatten().filter_map(|entry| entry.file_name().into_string().ok()).collect();
    names.retain(|name| name.ends_with(&ending) && name.len() == ending.len() + "2026-12-31 23.59.59".len());
    names.sort();
    for name in names.iter().rev().skip(ERROR_REPORTS) {
        // Not one the player wrote something about
        if !dir.join(name).join("memo.txt").exists() {
            let _ = fs::remove_dir_all(dir.join(name));
        }
    }
}

/// Deletes what's left of reports that weren't finished, as the process was ended while they were written
fn remove_parts(dir: &Path) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        if entry.file_name().to_string_lossy().ends_with(PART_MARK) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

/// Writes a report, and tells the front end (see `take_saved`)
fn save(report: Report) {
    let (dir, error_in) = (report.dir.clone(), report.error_in.clone());
    let result = write(report);
    if let (Ok(_), Some(game_name)) = (&result, error_in) {
        thin_out(&dir, &game_name);
    }
    match &result {
        Ok(path) => eprintln!("saved a bug report: {}", path.display()),
        Err(e) => eprintln!("couldn't save a bug report: {}", e),
    }
    SAVED.lock().unwrap_or_else(|e| e.into_inner()).push_back(result);
}

fn write(report: Report) -> Result<PathBuf, String> {
    fn write_all(dir: &Path, files: Vec<(String, Content)>) -> io::Result<()> {
        let to_io = |e: image::ImageError| io::Error::new(io::ErrorKind::Other, e.to_string());
        fs::create_dir_all(dir)?;
        for (name, content) in files {
            let path = dir.join(name);
            if let Some(folder) = path.parent() {
                fs::create_dir_all(folder)?;
            }
            match content {
                Content::Bytes(bytes) => fs::File::create(path)?.write_all(&bytes)?,
                Content::Picture(w, h, rgba) => {
                    if let Some(image) = image::RgbaImage::from_raw(w, h, rgba.into_vec()) {
                        image.save(path).map_err(to_io)?;
                    }
                },
                Content::Small(picture) => {
                    let wide = |value: u16, bits: u32| {
                        let most = (1u32 << bits) - 1;
                        ((u32::from(value) & most) * 255 / most) as u8
                    };
                    let rgb = picture.pixels.iter().flat_map(|&p| [wide(p >> 11, 5), wide(p >> 5, 6), wide(p, 5)]);
                    if let Some(image) = image::RgbImage::from_raw(picture.width, picture.height, rgb.collect()) {
                        image.save(path).map_err(to_io)?;
                    }
                },
                Content::Saves(files) => {
                    for (place, data) in &files.saves {
                        let path = path.join(place);
                        if let Some(folder) = path.parent() {
                            fs::create_dir_all(folder)?;
                        }
                        fs::write(path, data)?;
                    }
                },
            }
        }
        Ok(())
    }
    let part = report.dir.join(format!("{}{}", report.name, PART_MARK));
    if let Err(e) = write_all(&part, report.files) {
        let _ = fs::remove_dir_all(&part);
        return Err(e.to_string())
    }
    for i in 1.. {
        let name = if i == 1 { report.name.clone() } else { format!("{} ({})", report.name, i) };
        let path = report.dir.join(name);
        if !path.exists() {
            return fs::rename(&part, &path).map(|()| path).map_err(|e| e.to_string())
        }
    }
    unreachable!()
}

/// A time (in nanoseconds, local) as year-month-day hour:minute:second, with these between them
fn date_text(nanos: u128, between: [char; 5]) -> String {
    let time = datetime::DateTime::from_nanos(nanos);
    let [a, b, c, d, e] = between;
    format!(
        "{:04}{a}{:02}{b}{:02}{c}{:02}{d}{:02}{e}{:02}",
        time.year(),
        time.month(),
        time.day(),
        time.hour(),
        time.minute(),
        time.second(),
    )
}

fn describe_frame_times(times: &VecDeque<u32>) -> String {
    if times.is_empty() {
        return "frame times: none yet".into()
    }
    let total: u64 = times.iter().map(|&t| u64::from(t)).sum();
    let mut sorted: Vec<u32> = times.iter().copied().collect();
    sorted.sort_unstable();
    let ms = |t: u32| f64::from(t) / 1000.0;
    let mut text = format!(
        "last {} frames: {:.1} a second, usually {:.1} ms, longest {:.1} ms",
        times.len(),
        times.len() as f64 * 1e6 / (total.max(1) as f64),
        ms(sorted[sorted.len() / 2]),
        ms(sorted[sorted.len() - 1]),
    );
    text.push_str("\nframe times (ms):");
    for time in times {
        let _ = write!(text, " {:.0}", ms(*time));
    }
    text
}

fn describe_sound() -> String {
    let [own, music, others] = [0, 1, 2].map(|i| VOICES[i].load(Ordering::Relaxed));
    let mut text = match SOUND.get() {
        Some(ring) => format!("sound: {} Hz, {} channels", ring.rate, ring.channels),
        None => return "sound: off".into(),
    };
    let _ = write!(
        text,
        "; playing {} of the game's sounds, {} music, {} others; loudest {:.2} (1 is the most), {} samples cut off",
        own,
        music,
        others,
        f32::from_bits(PEAK.load(Ordering::Relaxed)),
        CLIPPED.load(Ordering::Relaxed),
    );
    #[cfg(target_os = "android")]
    {
        let _ = write!(text, "; {}", udon::session::output_stats());
    }
    text
}

/// How much memory the process uses, from Linux
fn memory_text() -> Option<String> {
    let status = fs::read_to_string("/proc/self/status").ok()?;
    let line = |name: &str| status.lines().find_map(|line| line.strip_prefix(name)).map(str::trim);
    Some(format!("{} now, {} at most", line("VmRSS:")?, line("VmHWM:")?))
}

impl Playing for Game {
    fn speed(&self) -> u32 {
        self.room.speed
    }

    fn sum(&self) -> u64 {
        state_sum(self)
    }

    fn screen(&mut self) -> (u32, u32, Box<[u8]>) {
        self.renderer.flush_queue();
        let (w, h) = self.back_buffer_size();
        (w, h, self.renderer.get_pixels(0, 0, w as _, h as _))
    }

    fn start_snapshot(&mut self, max_width: u32) {
        self.renderer.start_snapshot(max_width);
    }

    fn take_snapshot(&mut self) -> Option<(u32, u32, Box<[u8]>)> {
        self.renderer.take_snapshot()
    }

    fn describe(&mut self) -> String {
        describe_game(self)
    }

    fn describe_state(&mut self) -> String {
        describe_state(self)
    }

    fn sound_name(&self, id: i64) -> Option<String> {
        let sound = self.assets.sounds.get_asset(i32::try_from(id).ok()?)?;
        Some(self.decode_str(sound.name.as_ref()).into_owned())
    }
}

/// The game as a whole: its room, views, backgrounds and how much of everything there is
fn describe_game(game: &Game) -> String {
    let mut text = String::new();
    let room = &game.room;
    let room_name = game.assets.rooms.get_asset(room.id).map(|r| game.decode_str(r.name.as_ref()).into_owned());
    let studio = game.gms.is_some();
    let maker = match game.gm_version as u8 {
        _ if studio => "GameMaker: Studio".into(),
        _ if game.is_gm82 => "GameMaker 8.2".into(),
        version => format!("GameMaker 8.{}", version),
    };
    let _ = writeln!(text, "made with: {}", maker);
    let _ = writeln!(
        text,
        "room: {} {} ({}x{}, speed {}{}), colour {:?}{}",
        room.id,
        room_name.unwrap_or_default(),
        room.width,
        room.height,
        room.speed,
        if room.persistent { ", persistent" } else { "" },
        room.colour,
        if room.show_colour { "" } else { " (not drawn)" },
    );
    let _ = writeln!(
        text,
        "picture: {}x{}, in a window of {}x{}, zoomed {:?}",
        game.unscaled_width,
        game.unscaled_height,
        game.window_inner_size.0,
        game.window_inner_size.1,
        crate::zoom::get(),
    );
    for (i, view) in room.views.iter().enumerate().filter(|(_, view)| view.visible && room.views_enabled) {
        let _ = writeln!(
            text,
            "view {}: {:?} -> {},{} {}x{}, angle {}, follows {}",
            i,
            view.source(),
            view.port_x,
            view.port_y,
            view.port_w,
            view.port_h,
            view.angle,
            view.follow_target,
        );
    }
    for (i, bg) in room.backgrounds.iter().enumerate().filter(|(_, bg)| bg.visible) {
        let name = game.assets.backgrounds.get_asset(bg.background_id).map(|b| game.decode_str(b.name.as_ref()).into_owned());
        let _ = writeln!(
            text,
            "background {}: {} {}{} at {},{} speed {},{} tiled {},{} scale {},{} blend {} alpha {}",
            i,
            bg.background_id,
            name.unwrap_or_default(),
            if bg.is_foreground { " (in front)" } else { "" },
            bg.x_offset,
            bg.y_offset,
            bg.hspeed,
            bg.vspeed,
            bg.tile_horizontal,
            bg.tile_vertical,
            bg.xscale,
            bg.yscale,
            bg.blend,
            bg.alpha,
        );
    }
    let list = &room.instance_list;
    let active = list.count_all_active();
    let _ = writeln!(
        text,
        "there are: {} instances ({} active), {} sprites, {} backgrounds, {} fonts, {} sounds, {} surfaces, {} particles in {} systems",
        list.count_all(),
        active,
        game.assets.sprites.iter().flatten().count(),
        game.assets.backgrounds.iter().flatten().count(),
        game.assets.fonts.iter().flatten().count(),
        game.assets.sounds.iter().flatten().count(),
        game.surfaces.count(),
        game.particles.count().1,
        game.particles.count().0,
    );
    let _ = writeln!(
        text,
        "data structures: {} lists, {} maps, {} grids, {} stacks, {} queues, {} priority queues",
        game.lists.count(),
        game.maps.count(),
        game.grids.count(),
        game.stacks.count(),
        game.queues.count(),
        game.priority_queues.count(),
    );
    let _ = writeln!(
        text,
        "drawing: colour {:?} alpha {} font {} blend {:?} interpolation {} surface {:?} 3D {}",
        game.draw_colour,
        game.draw_alpha,
        game.draw_font_id,
        game.renderer.get_blend_mode(),
        game.renderer.get_pixel_interpolation(),
        game.surface_target,
        game.renderer.get_3d(),
    );
    let _ = writeln!(text, "graphics: {}", game.renderer.describe());
    text
}

/// The game's variables and instances, the instances from the back of the picture to the front
fn describe_state(game: &Game) -> String {
    let mut text = String::with_capacity(1 << 20);
    let _ = writeln!(text, "room {}, seed {}, clock {}", game.room.id, game.rand.seed(), game.clock.as_nanos());
    let _ = writeln!(text, "score {} lives {} health {}", game.score, game.lives, game.health);

    text.push_str("\n-- global variables --\n");
    let mut variables = BTreeMap::new();
    for (&id, field) in &game.globals.fields {
        variables.insert(game.compiler.get_field_name(id).unwrap_or_default(), field_text(game, field));
    }
    if let Some(runner) = &game.gms {
        for (&id, value) in &runner.globals {
            variables.insert(runner.program.any_name(id), var_text(value, 0));
        }
    }
    for (name, value) in variables {
        let _ = writeln!(text, "{} = {}", name, value);
    }

    let list = &game.room.instance_list;
    text.push_str("\n-- instances, from the back to the front --\n");
    let mut iter = list.iter_by_drawing();
    let mut place = 0;
    while let Some(handle) = iter.next(list) {
        describe_instance(&mut text, game, list.get(handle), place);
        place += 1;
    }
    text.push_str("\n-- instances that aren't active --\n");
    let mut iter = list.iter_inactive();
    while let Some(handle) = iter.next(list) {
        describe_instance(&mut text, game, list.get(handle), place);
        place += 1;
    }
    text
}

fn describe_instance(text: &mut String, game: &Game, instance: &Instance, place: usize) {
    if instance.state.get() == InstanceState::Deleted {
        return
    }
    let object = game.assets.objects.get_asset(instance.object_index.get());
    let object_name = object.map(|o| game.decode_str(o.name.as_ref()).into_owned()).unwrap_or_default();
    let sprite = game.assets.sprites.get_asset(instance.sprite_index.get());
    let sprite_name = sprite.map(|s| game.decode_str(s.name.as_ref()).into_owned()).unwrap_or_default();
    let _ = write!(
        text,
        "#{} {} {} at {},{} depth {}",
        place,
        instance.id.get(),
        object_name,
        instance.x.get(),
        instance.y.get(),
        instance.depth.get(),
    );
    for (on, name) in [
        (!instance.visible.get(), " invisible"),
        (instance.solid.get(), " solid"),
        (instance.persistent.get(), " persistent"),
    ] {
        if on {
            text.push_str(name);
        }
    }
    let _ = write!(
        text,
        "\n   before {},{} start {},{} speed {} direction {} ({},{}) gravity {} ({}) friction {}",
        instance.xprevious.get(),
        instance.yprevious.get(),
        instance.xstart.get(),
        instance.ystart.get(),
        instance.speed.get(),
        instance.direction.get(),
        instance.hspeed.get(),
        instance.vspeed.get(),
        instance.gravity.get(),
        instance.gravity_direction.get(),
        instance.friction.get(),
    );
    let _ = write!(
        text,
        "\n   sprite {} {} image {} speed {} scale {},{} angle {} blend {} alpha {} mask {}",
        instance.sprite_index.get(),
        sprite_name,
        instance.image_index.get(),
        instance.image_speed.get(),
        instance.image_xscale.get(),
        instance.image_yscale.get(),
        instance.image_angle.get(),
        instance.image_blend.get(),
        instance.image_alpha.get(),
        instance.mask_index.get(),
    );
    if instance.path_index.get() >= 0 {
        let _ = write!(
            text,
            "\n   path {} position {} speed {}",
            instance.path_index.get(),
            instance.path_position.get(),
            instance.path_speed.get(),
        );
    }
    if instance.timeline_index.get() >= 0 {
        let _ = write!(
            text,
            "\n   timeline {} position {} speed {} running {}",
            instance.timeline_index.get(),
            instance.timeline_position.get(),
            instance.timeline_speed.get(),
            instance.timeline_running.get(),
        );
    }
    let alarms: BTreeMap<u32, i32> = instance.alarms.borrow().iter().map(|(&n, &t)| (n, t)).filter(|&(_, t)| t >= 0).collect();
    if !alarms.is_empty() {
        let _ = write!(text, "\n   alarms {:?}", alarms);
    }
    let mut variables = BTreeMap::new();
    for (&id, field) in instance.fields.borrow().iter() {
        variables.insert(game.compiler.get_field_name(id).unwrap_or_default(), field_text(game, field));
    }
    if let Some(runner) = &game.gms {
        for (&id, value) in instance.gms_vars.borrow().iter() {
            variables.insert(runner.program.any_name(id), var_text(value, 0));
        }
    }
    if !variables.is_empty() {
        text.push_str("\n  ");
        for (name, value) in variables {
            let _ = write!(text, " {}={}", name, value);
        }
    }
    text.push('\n');
}

/// The most entries of an array, and letters of a string, that are written out
const ARRAY_ENTRIES: usize = 300;
const STRING_LETTERS: usize = 300;

fn quoted(string: &str) -> String {
    let mut text = format!("{:?}", string.chars().take(STRING_LETTERS).collect::<String>());
    if string.chars().nth(STRING_LETTERS).is_some() {
        text.push_str("...");
    }
    text
}

fn field_text(game: &Game, field: &Field) -> String {
    let value = |value: &Value| match value {
        Value::Real(number) => format!("{}", number.into_inner()),
        Value::Str(string) => quoted(&game.decode_str(string.as_ref())),
    };
    match field {
        Field::Single(single) => value(single),
        Field::Array(entries) => {
            // GM8's arrays are 32000 entries to a row
            let sorted: BTreeMap<u32, &Value> = entries.iter().map(|(&i, v)| (i, v)).collect();
            let mut text = String::from("[");
            for (i, entry) in sorted.iter().take(ARRAY_ENTRIES) {
                let _ = match i / 32000 {
                    0 => write!(text, "{}:{} ", i, value(entry)),
                    row => write!(text, "{},{}:{} ", row, i % 32000, value(entry)),
                };
            }
            if sorted.len() > ARRAY_ENTRIES {
                let _ = write!(text, "... {} in all", sorted.len());
            }
            text.truncate(text.trim_end().len());
            text.push(']');
            text
        },
    }
}

fn var_text(value: &Var, depth: usize) -> String {
    match value {
        Var::Real(number) => format!("{}", number),
        Var::Str(string) => quoted(&string.decode_utf8()),
        Var::Undefined => "undefined".into(),
        Var::Array(_) if depth > 2 => "[...]".into(),
        Var::Array(array) => {
            let mut text = String::from("[");
            let mut left = ARRAY_ENTRIES;
            for row in 0..array.height() {
                if array.height() > 1 {
                    text.push('[');
                }
                let shown = array.len(row).min(left);
                left -= shown;
                for entry in array.part(row, 0, shown) {
                    let _ = write!(text, "{} ", var_text(&entry, depth + 1));
                }
                if shown < array.len(row) {
                    let _ = write!(text, "... {} in all", array.len(row));
                }
                text.truncate(text.trim_end().len());
                if array.height() > 1 {
                    text.push_str("] ");
                }
                if left == 0 {
                    break
                }
            }
            text.truncate(text.trim_end().len());
            text.push(']');
            text
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inputs_can_be_read_back() {
        let inputs = [
            Input::KeyDown(37),
            Input::KeyUp(160),
            Input::MouseMove(-3, 607),
            Input::MouseDown(1),
            Input::MouseUp(2),
            Input::WheelUp,
            Input::WheelDown,
            Input::Resize(2400, 1080),
            Input::Close,
        ];
        for input in inputs {
            let mut text = String::new();
            input.write(&mut text);
            assert_eq!(Input::parse(&text), Some(input), "{}", text);
        }
        assert_eq!(Input::parse("q1"), None);
        assert_eq!(Input::parse(""), None);
    }

    #[test]
    fn a_recording_can_be_read_back() {
        let text = "H clock 1797949074553000000\nH seed -5\nP 1 1 s800,608\nR 12345\nP 7 5 d37 m1,2\nA 1 e38182\n\
                    A 0 \nV 3 0.5\nC 50 ff\nE 60 55 stopped\n";
        let replay = Replay::parse(text).unwrap();
        assert_eq!((replay.start.clock, replay.start.seed), (1797949074553000000, -5));
        assert_eq!(replay.polls[0], (1, vec![Input::Resize(800, 608)]));
        assert_eq!(replay.polls[1], (7, vec![Input::KeyDown(37), Input::MouseMove(1, 2)]));
        assert_eq!(replay.seeds, [12345]);
        assert_eq!(replay.answers[0], Answer { button: 1, text: "あ".into() });
        assert_eq!(replay.answers[1], Answer { button: 0, text: String::new() });
        assert_eq!(replay.live, [(3, 0.5)]);
        assert_eq!(replay.checks, [(50, 255)]);
        assert_eq!((replay.end, replay.stopped), (Some((60, 56)), true));
        let replay = Replay::parse("E 60 55").unwrap();
        assert_eq!((replay.end, replay.stopped), (Some((60, 55)), false));
        assert!(Replay::parse("P 1 1 zz").is_err());
    }

    #[test]
    fn a_game_is_unpacked_until_the_first_pause() {
        let at = |ms: u64| SystemTime::UNIX_EPOCH + Duration::from_millis(1_000_000_000 + ms);
        let by = |files: &[(u64, u64)]| {
            let end = unpacked_by(at(0), files.iter().map(|&(ms, size)| (at(ms), size)));
            end.duration_since(at(0)).unwrap().as_millis()
        };
        assert_eq!(by(&[]), 0);
        // In any order, for longer than the pause altogether
        assert_eq!(by(&[(2300, 5), (900, 5), (1600, 5), (0, 5)]), 2300);
        // It takes a minute to write 200 MB
        assert_eq!(by(&[(60_000, 200_000_000), (60_500, 5)]), 60_500);
        // Played at once, and once more much later
        assert_eq!(by(&[(5_000_000, 5), (10, 5), (1900, 5)]), 10);
        assert_eq!(by(&[(1001, 5)]), 0);
    }

    #[test]
    fn saves_are_the_files_changed_after_the_game_was_unpacked() {
        let dir = std::env::temp_dir().join(format!("iwannaopen_report_{}", std::process::id()));
        fs::create_dir_all(dir.join("Data")).unwrap();
        fs::create_dir_all(dir.join("Empty")).unwrap();
        fs::write(dir.join("game.exe"), b"exe").unwrap();
        fs::write(dir.join("Data/save1"), b"one").unwrap();
        fs::write(dir.join("Data/big"), vec![0; START_FILE as usize + 1]).unwrap();
        let now = SystemTime::now();
        let hours = |n: u64| Duration::from_secs(n * 3600);
        let set_exe_time = |time: SystemTime| {
            fs::File::options().write(true).open(dir.join("game.exe")).unwrap().set_modified(time).unwrap()
        };
        let saves_with = |unpacked: Option<SystemTime>, known: &[PathBuf]| {
            let files = start_files(&dir, &dir.join("game.exe"), unpacked, known);
            assert_eq!(files.list.lines().count(), 4);
            assert_eq!(files.list.lines().last().map(|line| line.ends_with(" 0 Empty/")), Some(true));
            let names = files.saves.iter().map(|(path, _)| path.to_string_lossy().replace('\\', "/"));
            (names.collect::<Vec<_>>(), files.list.lines().any(|line| line.starts_with('+') && line.ends_with("big")))
        };
        let saves = |unpacked: Option<SystemTime>| saves_with(unpacked, &[]);
        // Unpacked an hour ago, and played since
        set_exe_time(now - hours(2));
        assert_eq!(saves(Some(now - hours(1))), (vec!["Data/save1".into()], true));
        // Without that time, the exe's counts
        assert_eq!(saves(None), (vec!["Data/save1".into()], true));
        // Not played since it was unpacked
        assert_eq!(saves(Some(now + hours(1))), (vec![], false));
        // But this one came from another device
        let known = [dir.join("Data/save1")];
        assert_eq!(saves_with(Some(now + hours(1)), &known), (vec!["Data/save1".into()], false));
        // Its exe is as new as the rest: it was unpacked again after that
        set_exe_time(now);
        assert_eq!(saves(Some(now - hours(1))), (vec![], false));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn dates() {
        assert_eq!(date_text(1797949074553000000, ['-', '-', ' ', '.', '.']), "2026-12-22 14.17.54");
    }
}
