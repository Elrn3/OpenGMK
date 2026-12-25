//! IWannaOpen: plays games by running their exe on a small PC that only exists in memory (see the crate minipc).
//!
//! That's for games made with GameMaker: Studio's YoYo Compiler (YYC). It turned their code into machine code and put
//! it in the exe together with GameMaker's own runtime, so there's nothing left that gms.rs could run. This is what's
//! around the small PC: its screen, speakers, keyboard and clock, which are those of this device.

mod graphics;
mod hints;
mod programs;
mod sound;

use crate::{
    devtest,
    game::{
        dialogs::{self, Dialog},
        set_display_rect,
    },
    gml::datetime,
    input,
    report::{self, Playing},
};
use graphics::Renderer;
use hints::Hints;
use minipc::{
    graphics::Graphics,
    windows::{
        game_folders,
        host::{Answer, Buttons, Host, Input, Pixels, Poll, Question, SoundFormat, Start},
        Event, Pc,
    },
};
use ramen::{
    connection::Connection,
    event::Event as WindowEvent,
    window::{Controls, Window},
};
use sound::Speakers;
use std::{
    any::Any,
    fmt::Write as _,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// Keeps the small PC's clock together with the real one
struct Clock {
    /// When the PC's clock was at 0, going by where it is now
    start: Instant,
    /// Whether the PC waits for the real time, or goes as fast as it can
    limited: bool,
    /// How long it has waited in all
    waited: Duration,
    /// How often it skipped, and how far in all
    skips: (u32, Duration),
}

impl Clock {
    fn new(limited: bool) -> Self {
        Self { start: Instant::now(), limited, waited: Duration::ZERO, skips: (0, Duration::ZERO) }
    }

    /// Waits until the PC's clock isn't ahead any more
    fn wait(&mut self, now: u64) {
        let due = self.start + Duration::from_nanos(now);
        match due.checked_duration_since(Instant::now()) {
            Some(left) if self.limited => {
                datetime::sleep(left);
                self.waited += left;
            },
            _ => (),
        }
    }

    /// How far the PC's clock has to skip ahead because this device is too slow
    fn behind(&mut self, now: u64) -> u64 {
        // A frame that takes longer than it should isn't worth it: the PC soon catches up
        const TOO_SLOW: Duration = Duration::from_millis(50);
        // Something else happened, such as the app being paused. Then the PC was switched off, so to say.
        const STOPPED: Duration = Duration::from_secs(1);
        let behind = self.start.elapsed().saturating_sub(Duration::from_nanos(now));
        if !self.limited || behind < TOO_SLOW {
            0
        } else if behind < STOPPED {
            behind.as_nanos() as u64
        } else {
            self.start += behind;
            0
        }
    }

    /// The PC's clock skips ahead by so much
    fn skip(&mut self, now: u64, nanoseconds: u64) {
        self.skips.0 += 1;
        self.skips.1 += Duration::from_nanos(nanoseconds);
        // In a replay that's how it was when the report was made, and this device can be faster
        let ahead = Duration::from_nanos(now + nanoseconds).saturating_sub(self.start.elapsed());
        self.start = self.start.checked_sub(ahead).unwrap_or(self.start);
    }
}

/// What's around the small PC
struct Front {
    window: Window,
    renderer: Renderer,
    speakers: Speakers,
    clock: Clock,
    hints: Option<Hints>,
    /// When the last picture was shown, on the real clock and on the PC's, and how long the PC had waited until then
    last_picture: (Instant, u64, Duration),
    /// How big the inside of the program's window is
    size: (u32, u32),
    shown: bool,
    /// When the player closed the window
    closed: Option<Instant>,
    _connection: Connection,
}

/// The key that a virtual-key code stands for on a keyboard: the PC wants to know which Shift it is
fn real_key(key: u8) -> u8 {
    const SHIFT: u8 = 0x10;
    const CONTROL: u8 = 0x11;
    const ALT: u8 = 0x12;
    match key {
        SHIFT => 0xa0,
        CONTROL => 0xa2,
        ALT => 0xa4,
        key => key,
    }
}

impl Front {
    fn new(limited: bool) -> Result<Self, String> {
        let connection = Connection::new().map_err(|e| e.to_string())?;
        let size = (640, 480);
        #[cfg(all(unix, not(target_os = "android")))]
        unsafe {
            crate::render::opengl::glx::glx_init(connection.xdisplay(), connection.xscreenid());
        }
        #[allow(unused_mut)]
        let mut builder = connection
            .builder()
            .class_name("OpenGMK")
            .visible(false)
            .size((size.0 as _, size.1 as _))
            .title(String::new())
            .resizable(false)
            .controls(Some(Controls::new()));
        #[cfg(all(unix, not(target_os = "android")))]
        unsafe {
            let glx = crate::render::opengl::glx::GLX.as_ref().ok_or("there's no GLX")?;
            builder = builder.depth(glx.depth).visual(glx.visual);
        }
        let window = builder.build().map_err(|e| e.to_string())?;
        let mut renderer = Renderer::new(&connection, &window)?;
        renderer.set_window(size.0, size.1);
        Ok(Self {
            window,
            renderer,
            speakers: Speakers::new(limited),
            clock: Clock::new(limited),
            hints: if limited { Hints::new() } else { None },
            last_picture: (Instant::now(), 0, Duration::ZERO),
            size,
            shown: false,
            closed: None,
            _connection: connection,
        })
    }

    /// A picture was shown at this time on the PC's clock
    fn picture_shown(&mut self, now: u64) {
        // Longer than that isn't work: the app was paused, for example
        const MOST: Duration = Duration::from_millis(250);
        let picture = (Instant::now(), now, self.clock.waited);
        let last = std::mem::replace(&mut self.last_picture, picture);
        let work = (picture.0 - last.0).saturating_sub(picture.2 - last.2);
        if let Some(hints) = self.hints.as_mut().filter(|_| work < MOST) {
            hints.report(work, Duration::from_nanos(now - last.1));
        }
    }

    /// What the player did since the last time, with the mouse in the game's pixels
    fn new_inputs(&mut self) -> Vec<report::Input> {
        self.window.poll_events();
        let events: Vec<WindowEvent> = self.window.events().into_iter().copied().collect();
        if let Some(mut inputs) = report::begin_poll() {
            if events.iter().any(|event| matches!(event, WindowEvent::CloseRequest)) {
                inputs.push(report::Input::Close);
            }
            return inputs
        }
        let mut inputs = devtest::take_inputs();
        for event in events {
            inputs.push(match event {
                WindowEvent::KeyboardDown(key) => report::Input::KeyDown(input::ramen2vk(key)),
                WindowEvent::KeyboardUp(key) => report::Input::KeyUp(input::ramen2vk(key)),
                WindowEvent::MouseMove((x, y)) => {
                    let (x, y) = self.window_to_game(x.into(), y.into());
                    report::Input::MouseMove(x, y)
                },
                WindowEvent::MouseDown(button) => report::Input::MouseDown(input::ramen2mb(button)),
                WindowEvent::MouseUp(button) => report::Input::MouseUp(input::ramen2mb(button)),
                WindowEvent::ScrollUp => report::Input::WheelUp,
                WindowEvent::ScrollDown => report::Input::WheelDown,
                WindowEvent::Resize((width, height)) => report::Input::Resize(width.into(), height.into()),
                WindowEvent::CloseRequest => report::Input::Close,
                _ => continue,
            });
        }
        inputs
    }

    /// Where the picture is in the window: left, top, width and height
    fn place(&self) -> (i32, i32, i32, i32) {
        self.renderer.place(self.size.0, self.size.1)
    }

    fn window_to_game(&self, x: i32, y: i32) -> (i32, i32) {
        let (left, top, width, height) = self.place();
        let ((x, y), (game_width, game_height)) = ((x - left, y - top), (self.size.0 as i32, self.size.1 as i32));
        (x * game_width / width.max(1), y * game_height / height.max(1))
    }
}

impl Host for Front {
    fn start(&mut self) -> Start {
        const MINUTE: u128 = 60_000_000_000;
        let clock = datetime::now_as_nanos();
        let zone = datetime::local_offset().whole_minutes().into();
        let start = report::Start { clock, zone, seed: 0 };
        let report::Start { clock, zone, .. } = report::begin_run(start).unwrap_or(start);
        self.clock.start = Instant::now();
        Start { time: (clock as i128 - i128::from(zone) * MINUTE as i128) as u64, zone }
    }

    fn wait(&mut self, now: u64) {
        self.clock.wait(now);
    }

    fn poll(&mut self, now: u64) -> Poll {
        let inputs = self.new_inputs();
        report::note_inputs(&inputs);
        self.clock.start += self.renderer.take_paused();
        let behind = self.clock.behind(now);
        let behind = report::live("time that the small PC skips", 0, behind as f64) as u64;
        if behind > 0 {
            self.clock.skip(now, behind);
        }
        let inputs = inputs.into_iter().filter_map(|input| {
            Some(match input {
                report::Input::KeyDown(key) => Input::Key(real_key(key), true),
                report::Input::KeyUp(key) => Input::Key(real_key(key), false),
                report::Input::MouseMove(x, y) => Input::Mouse(x, y),
                report::Input::MouseDown(button) => Input::Button(button as u8, true),
                report::Input::MouseUp(button) => Input::Button(button as u8, false),
                report::Input::WheelUp => Input::Wheel(1),
                report::Input::WheelDown => Input::Wheel(-1),
                report::Input::Resize(width, height) => {
                    // The PC isn't told about this one. (The window of a report from a phone isn't this one.)
                    if !report::from_elsewhere() {
                        self.renderer.set_window(width, height);
                    }
                    return None
                },
                report::Input::Close => {
                    self.closed.get_or_insert_with(Instant::now);
                    Input::Close
                },
            })
        });
        let poll = Poll { inputs: inputs.collect(), behind };
        if cfg!(target_os = "android") {
            set_display_rect(self.place());
        }
        poll
    }

    fn ask(&mut self, question: &Question) -> Answer {
        let before = Instant::now();
        let text = question.text.clone();
        let dialog = match (&question.input, &question.buttons) {
            (Some(default), _) => Dialog::Input { text, default: default.clone(), number: false },
            (None, Buttons::Named(names)) if names.len() > 1 => match &names[..] {
                [yes, no] if yes == "Yes" && no == "No" => Dialog::Question { text },
                names => Dialog::Buttons { text, buttons: [0, 1, 2].map(|n| names.get(n).cloned()) },
            },
            (None, Buttons::Windows(numbers)) if numbers.len() > 1 => {
                Dialog::MessageBox { text, buttons: [0, 1, 2].map(|n| numbers.get(n).copied()) }
            },
            _ => Dialog::Message { text },
        };
        let answer = report::dialog_answer(|| dialogs::ask(dialog));
        // It wasn't the PC that took so long
        self.clock.start += before.elapsed();
        Answer { button: usize::from(answer.button).checked_sub(1), input: answer.text }
    }

    fn window(&mut self, title: &str, width: u32, height: u32) {
        self.window.set_title(title);
        if (width, height) != self.size && width > 0 && height > 0 {
            self.size = (width, height);
            self.window.set_size((width as _, height as _));
            if !cfg!(target_os = "android") {
                self.renderer.set_window(width, height);
            }
        }
    }

    fn graphics(&mut self) -> &mut dyn Graphics {
        &mut self.renderer
    }

    fn decode(&mut self, file: &[u8]) -> Option<Pixels> {
        let image = image::load_from_memory(file).ok()?.into_rgba8();
        Some(Pixels { width: image.width(), height: image.height(), rgba: image.into_raw() })
    }

    fn sound(&mut self, buffer: u32, format: SoundFormat, samples: &[u8]) {
        self.speakers.play(buffer, format, samples);
    }

    fn sound_stops(&mut self, buffer: u32) {
        self.speakers.stop(buffer);
    }

    fn log(&mut self, line: &str) {
        eprintln!("[pc] {}", line);
    }

    fn any(&mut self) -> &mut dyn Any {
        self
    }
}

/// The folder for the PC's temporary files. It's always empty when a game starts, and gone when it ends.
struct Temporary(PathBuf);

impl Temporary {
    fn new() -> Self {
        // If the system ends the app before the game is over, launch.rs finds this by its name the next time
        let folder = std::env::temp_dir().join(format!("gm_ttt_pc{}", std::process::id()));
        std::fs::remove_dir_all(&folder).ok();
        Self(folder)
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

/// A game that's being played
struct Session {
    pc: Pc,
}

impl Session {
    fn front(&mut self) -> &mut Front {
        self.pc.host.any().downcast_mut().expect("there's always a Front around the PC")
    }

    fn run(&mut self) -> Result<(), String> {
        loop {
            devtest::press_keys();
            match self.pc.run() {
                Event::Frame => (),
                Event::Ended(_) => return Ok(()),
                Event::Stopped(why) => return Err(why),
            }
            let now = self.pc.now();
            let front = self.front();
            if !front.shown {
                front.window.set_visible(true);
                front.shown = true;
            }
            front.picture_shown(now);
            // The game gets a moment to end by itself
            let is_closed = front.closed.map_or(false, |closed| closed.elapsed() > Duration::from_secs(1));
            let replay_over = report::after_frame(self);
            if devtest::frame_done(self) || replay_over || is_closed {
                return Ok(())
            }
        }
    }
}

impl Playing for Session {
    fn speed(&self) -> u32 {
        // It's up to the program, which most often wants this or 60
        50
    }

    fn sum(&self) -> u64 {
        // How many instructions there were says a lot: nothing else is as easy to change
        let numbers = [self.pc.cpu.count, self.pc.now()].into_iter();
        let numbers = numbers.chain(self.pc.cpu.now.regs.iter().map(|&n| n.into()));
        numbers.fold(0, |sum: u64, n| (sum ^ n).wrapping_mul(0x100_0000_01b3).rotate_left(29))
    }

    fn screen(&mut self) -> (u32, u32, Box<[u8]>) {
        let (width, height, pixels) = self.front().renderer.shown().unwrap_or((1, 1, vec![0; 4]));
        (width, height, pixels.into_boxed_slice())
    }

    fn start_snapshot(&mut self, max_width: u32) {
        self.front().renderer.start_snapshot(max_width);
    }

    fn take_snapshot(&mut self) -> Option<(u32, u32, Box<[u8]>)> {
        self.front().renderer.take_snapshot()
    }

    fn describe(&mut self) -> String {
        let mut text = String::from("made with: GameMaker: Studio, running its exe\n");
        let (frames, now, count) = (self.pc.frames, self.pc.now(), self.pc.cpu.count);
        let _ = writeln!(text, "small PC: {} pictures, {} instructions, clock at {} ns", frames, count, now);
        let front = self.front();
        let (waited, skips) = (front.clock.waited.as_secs_f64(), front.clock.skips);
        let _ = writeln!(
            text,
            "speed: {:.0}% of the time was left, {} skips, {} ms in all",
            100e9 * waited / now.max(1) as f64,
            skips.0,
            skips.1.as_millis(),
        );
        let _ = writeln!(
            text,
            "picture: {}x{}, at {:?} in the window, zoomed {:?}",
            front.size.0,
            front.size.1,
            front.place(),
            crate::zoom::get(),
        );
        let _ = writeln!(text, "graphics: {}", front.renderer.describe());
        let _ = writeln!(text, "sound: {}", front.speakers.describe());
        text
    }

    fn describe_state(&mut self) -> String {
        let mut text = String::from("-- what the program's threads are doing --\n");
        text.push_str(&self.pc.describe());
        text.push_str("\n-- calls of Windows functions --\n");
        for (name, count) in self.pc.calls() {
            let _ = writeln!(text, "{} {}", name, count);
        }
        text
    }

    fn sound_name(&self, _: i64) -> Option<String> {
        None
    }
}

/// Whether the exe at `path` is one that has to be played like this
pub fn is_game(path: &Path, exe: &[u8]) -> bool {
    let support = crate::gms::support(path, exe);
    let wanted = support == Some(crate::gms::Support::Yyc) || support.is_some() && devtest::small_pc();
    wanted && minipc::pe::place(exe).is_ok()
}

/// Plays the game in `path`, whose contents are `exe`, until it ends. `limited` is false to go as fast as possible.
pub fn play(path: &Path, exe: &[u8], limited: bool) -> Result<(), String> {
    let path = path.canonicalize().map_err(|e| format!("failed to resolve game path: {}", e))?;
    let folder = path.parent().ok_or("the exe isn't in a folder")?;
    let name = path.file_name().map_or(String::new(), |name| name.to_string_lossy().into_owned());
    let mut front = Front::new(limited)?;
    // As the game does it itself: "interpolate colours between pixels" is in its settings
    let info = crate::gms::summary(&path, exe).map_or(0, |summary| summary.info);
    front.renderer.smooth = info & gmsdata::info::INTERPOLATE != 0;
    let temporary = Temporary::new();
    let mut pc = Pc::new(&name, exe, game_folders(folder.to_path_buf(), temporary.0.clone()), Box::new(front))?;
    pc.verbose = devtest::config().is_some();
    let mut session = Session { pc };
    let result = session.run();
    if let Err(error) = &result {
        report::save_after_error(&mut session, error);
    }
    report::end_run();
    if devtest::config().is_some() {
        eprintln!("[pc] {}", session.describe());
    }
    result.map_err(|error| format!("the game's exe stopped: {}", error))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_waits_and_skips() {
        const MILLISECOND: u64 = 1_000_000;
        let mut clock = Clock::new(true);
        let before = Instant::now();
        clock.wait(20 * MILLISECOND);
        assert!(before.elapsed() >= Duration::from_millis(15));
        assert_eq!(clock.behind(20 * MILLISECOND), 0);
        // 200 ms late
        clock.start -= Duration::from_millis(200);
        let behind = clock.behind(20 * MILLISECOND);
        assert!((195 * MILLISECOND..400 * MILLISECOND).contains(&behind), "{}", behind);
        clock.skip(20 * MILLISECOND, behind);
        assert_eq!(clock.behind(20 * MILLISECOND + behind), 0);
        // A skip from a report on a faster device: the PC doesn't have to wait then
        clock.skip(20 * MILLISECOND + behind, 500 * MILLISECOND);
        let before = Instant::now();
        clock.wait(20 * MILLISECOND + behind + 500 * MILLISECOND);
        assert!(before.elapsed() < Duration::from_millis(100));
        // Paused for a minute
        clock.start -= Duration::from_secs(60);
        assert_eq!(clock.behind(20 * MILLISECOND + behind + 500 * MILLISECOND), 0);
        assert_eq!(clock.behind(20 * MILLISECOND + behind + 500 * MILLISECOND), 0);
    }
}
