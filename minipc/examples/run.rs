//! Runs a program without a window or sound, to see what it does:
//!
//!     run EXE FRAMES
//!
//! These environment variables change what happens:
//!
//! - SAVE=FOLDER: where the program's saves go, instead of a folder "saves" next to it
//! - KEYS=FRAME:KEY[:FRAMES],...: presses keys (virtual-key codes) once that many frames were shown
//! - ANSWERS=N,...: the buttons to press in boxes that pop up, from 0 on
//! - SOUND=FILE: writes the sound to a WAV file
//! - HASH=1: prints sums of the memory at the end, which tell whether two runs were the same
//! - CALLS=1: prints how often the program called each Windows function
//! - TRACE=1, or TRACE=FRAME: prints each call, from a frame on
//! - VERBOSE=1: prints other things about what the program does
//! - CONSOLE=1: gives the program a console, and prints what it writes to it (it doesn't do quite the same then)
//! - SLOWLY=1: runs every instruction the slow way
//! - TIMES=1: prints how long the frames took
//! - EACH=1: prints for each frame how long it took, how far the PC's clock got, and how many instructions it had
//! - DRAWS=FRAME: prints everything that's drawn in a frame, and what's set for it that has changed

use minipc::{
    graphics::{Clear, Code, Draw, Format, Graphics, Indices, Nothing, Rectangle, State},
    memory::SIZE,
    windows::{game_folders, host::*, Event, Pc, GAME_FOLDER},
};
use std::{
    any::Any,
    collections::VecDeque,
    env, fs,
    path::PathBuf,
    time::{Duration, Instant},
};

/// Prints what's drawn
struct Printer {
    on: bool,
    last: State,
}

impl Printer {
    /// Prints what's set now and wasn't the last time
    fn print_state(&mut self, state: &State) {
        let last = &self.last;
        let mut line = String::new();
        let mut put = |text: String| {
            line += " ";
            line += &text;
        };
        for n in (0..256).filter(|&n| state.render[n] != last.render[n]) {
            put(format!("render{}={:x}", n, state.render[n]));
        }
        for (n, (now, last)) in state.stages.iter().zip(&last.stages).enumerate() {
            for k in (0..33).filter(|&k| now[k] != last[k]) {
                put(format!("stage{}.{}={:x}", n, k, now[k]));
            }
        }
        for (n, (now, last)) in state.samplers.iter().zip(&last.samplers).enumerate() {
            for k in (0..14).filter(|&k| now[k] != last[k]) {
                put(format!("sampler{}.{}={:x}", n, k, now[k]));
            }
        }
        for n in (0..state.textures.len()).filter(|&n| state.textures[n] != last.textures[n]) {
            put(format!("texture{}={:x?}", n, state.textures[n]));
        }
        for (name, now, last) in [
            ("world", &state.world, &last.world),
            ("view", &state.view, &last.view),
            ("projection", &state.projection, &last.projection),
            ("texture0", &state.texture_matrices[0], &last.texture_matrices[0]),
        ] {
            if now != last {
                put(format!("{}={:?}", name, now));
            }
        }
        if state.viewport != last.viewport {
            put(format!("{:?}", state.viewport));
        }
        if state.scissor != last.scissor {
            put(format!("scissor={:?}", state.scissor));
        }
        if state.lights != last.lights || state.material != last.material {
            put(format!("lights={:?} {:?}", state.lights, state.material));
        }
        if state.layout != last.layout {
            put(format!("layout={:?}", state.layout));
        }
        if (state.vertex_shader, state.pixel_shader) != (last.vertex_shader, last.pixel_shader) {
            put(format!("shaders={:x?} {:x?}", state.vertex_shader, state.pixel_shader));
        }
        if (state.target, state.depth) != (last.target, last.depth) {
            put(format!("target={:x?} depth={:x?}", state.target, state.depth));
        }
        for (name, now, last) in [
            ("v", &state.constants.vertex_floats[..], &last.constants.vertex_floats[..]),
            ("p", &state.constants.pixel_floats[..], &last.constants.pixel_floats[..]),
        ] {
            for n in (0..now.len()).filter(|&n| now[n] != last[n]) {
                put(format!("{}{}={:?}", name, n, now[n]));
            }
        }
        if state.constants.vertex_switches != last.constants.vertex_switches {
            put(format!("vb={:?}", state.constants.vertex_switches));
        }
        if state.constants.pixel_switches != last.constants.pixel_switches {
            put(format!("pb={:?}", state.constants.pixel_switches));
        }
        println!("  set{}", line);
        self.last = state.clone();
    }
}

impl Graphics for Printer {
    fn create(&mut self, picture: u32, width: u32, height: u32, levels: u32, format: Format, target: bool) {
        println!("create {:x}: {}x{}, {} levels, {:?}, target {}", picture, width, height, levels, format, target);
    }

    fn remove(&mut self, picture: u32) {
        println!("remove {:x}", picture);
    }

    fn write(&mut self, picture: u32, level: u32, part: Rectangle, _: &[u8]) {
        println!("write {:x} {} {:?}", picture, level, part);
    }

    fn read(&mut self, picture: u32, level: u32, part: Rectangle) -> Vec<u8> {
        println!("read {:x} {} {:?}", picture, level, part);
        Nothing.read(picture, level, part)
    }

    fn create_shader(&mut self, shader: u32, code: Code) {
        match code {
            Code::Compiled(code) => println!("shader {:x}: {} words", shader, code.len()),
            Code::Original(original) => {
                println!("shader {:x}: {:?} {:?}", shader, original.uniforms, original.inputs);
            },
        }
    }

    fn remove_shader(&mut self, _: u32) {}

    fn clear(&mut self, state: &State, clear: &Clear) {
        if self.on {
            self.print_state(state);
            println!("clear {:?} {:x?} {:?} {:?}", clear.parts, clear.color, clear.depth, clear.stencil);
        }
    }

    fn draw(&mut self, state: &State, draw: &Draw) {
        if self.on {
            self.print_state(state);
            println!("draw {:?} {} {}", draw.kind, draw.count, match draw.indices {
                None => "",
                Some(Indices::Short(_)) => "by short numbers",
                Some(Indices::Long(_)) => "by numbers",
            });
            for stream in &draw.streams {
                for vertex in stream.data.chunks_exact((stream.stride as usize).max(4)).take(4) {
                    let values = vertex.chunks_exact(4).map(|value| {
                        let bits = u32::from_le_bytes([value[0], value[1], value[2], value[3]]);
                        let number = f32::from_bits(bits);
                        if (1e-6..1e6).contains(&number.abs()) || bits == 0 {
                            format!("{}", number)
                        } else {
                            format!("{:08x}", bits)
                        }
                    });
                    println!("    {}", values.collect::<Vec<_>>().join(" "));
                }
            }
        }
    }

    fn stretch(&mut self, from: (u32, u32), from_part: Rectangle, to: (u32, u32), to_part: Rectangle, smooth: bool) {
        if self.on {
            println!("stretch {:x?} {:?} to {:x?} {:?}, smooth {}", from, from_part, to, to_part, smooth);
        }
    }

    fn present(&mut self, picture: u32) {
        if self.on {
            println!("present {:x}", picture);
        }
    }
}

struct Quiet {
    graphics: Nothing,
    printer: Option<(u64, Printer)>,
    frames: u64,
    keys: VecDeque<(u64, u8, bool)>,
    answers: VecDeque<usize>,
    format: SoundFormat,
    sound: Vec<u8>,
}

impl Host for Quiet {
    fn start(&mut self) -> Start {
        Start { time: 1_735_689_600_000_000_000, zone: 540 }
    }

    fn wait(&mut self, _: u64) {}

    fn poll(&mut self, _: u64) -> Poll {
        let mut inputs = Vec::new();
        while let Some(&(_, key, down)) = self.keys.front().filter(|key| key.0 <= self.frames) {
            inputs.push(Input::Key(key, down));
            self.keys.pop_front();
        }
        Poll { inputs, behind: 0 }
    }

    fn ask(&mut self, question: &Question) -> Answer {
        println!("question: {:?}", question);
        Answer { button: self.answers.pop_front(), input: String::new() }
    }

    fn window(&mut self, title: &str, width: u32, height: u32) {
        println!("window: {} ({}x{})", title, width, height);
    }

    fn graphics(&mut self) -> &mut dyn Graphics {
        match &mut self.printer {
            Some((frame, printer)) => {
                printer.on = *frame == self.frames;
                printer
            },
            None => &mut self.graphics,
        }
    }

    fn decode(&mut self, file: &[u8]) -> Option<Pixels> {
        let image = image::load_from_memory(file).ok()?.into_rgba8();
        Some(Pixels { width: image.width(), height: image.height(), rgba: image.into_raw() })
    }

    fn sound(&mut self, _buffer: u32, format: SoundFormat, samples: &[u8]) {
        self.format = format;
        self.sound.extend_from_slice(samples);
    }

    fn log(&mut self, line: &str) {
        println!("{}", line);
    }

    fn any(&mut self) -> &mut dyn Any {
        self
    }
}

/// A sum of many bytes that's fast enough for all of the memory
fn sum(data: &[u8]) -> u64 {
    data.chunks(8).fold(0xcbf2_9ce4_8422_2325, |sum, part| {
        let mut bytes = [0; 8];
        bytes[..part.len()].copy_from_slice(part);
        (sum ^ u64::from_le_bytes(bytes)).wrapping_mul(0x100_0000_01b3).rotate_left(29)
    })
}

fn wav(format: SoundFormat, samples: &[u8]) -> Vec<u8> {
    let block = format.channels * format.bits / 8;
    let mut file = b"RIFF".to_vec();
    file.extend((samples.len() as u32 + 36).to_le_bytes());
    file.extend(b"WAVEfmt \x10\0\0\0\x01\0");
    file.extend(format.channels.to_le_bytes());
    file.extend(format.rate.to_le_bytes());
    file.extend((format.rate * u32::from(block)).to_le_bytes());
    file.extend(block.to_le_bytes());
    file.extend(format.bits.to_le_bytes());
    file.extend(b"data");
    file.extend((samples.len() as u32).to_le_bytes());
    file.extend(samples);
    file
}

fn main() {
    let arguments: Vec<String> = env::args().collect();
    let (Some(path), Some(frames)) = (arguments.get(1), arguments.get(2).and_then(|n| n.parse().ok())) else {
        return println!("run EXE FRAMES")
    };
    let path = PathBuf::from(path);
    let setting = |name: &str| env::var(name).ok();
    let mut keys = Vec::new();
    for press in setting("KEYS").iter().flat_map(|keys| keys.split(',')).filter(|press| !press.is_empty()) {
        let parts: Vec<u64> = press.split(':').map(|part| part.parse().expect("KEYS=FRAME:KEY[:FRAMES],...")).collect();
        keys.push((parts[0], parts[1] as u8, true));
        keys.push((parts[0] + parts.get(2).copied().unwrap_or(1), parts[1] as u8, false));
    }
    keys.sort_by_key(|key| key.0);
    let answers = setting("ANSWERS").unwrap_or_default();
    let answers = answers.split(',').filter_map(|n| n.parse().ok()).collect();

    let folder = path.parent().expect("the program is in a folder").to_path_buf();
    let saves = setting("SAVE").map_or(folder.join("saves"), PathBuf::from);
    let mut folders = game_folders(saves.clone(), saves.join("Temp"));
    folders[0].name = GAME_FOLDER.into();
    folders[0].real = folder;
    let draws = setting("DRAWS").and_then(|frame| frame.parse().ok());
    let host = Quiet {
        graphics: Nothing,
        printer: draws.map(|frame| (frame, Printer { on: false, last: State::new() })),
        frames: 0,
        keys: keys.into(),
        answers,
        format: SoundFormat::default(),
        sound: Vec::new(),
    };
    let name = path.file_name().map_or(String::new(), |name| name.to_string_lossy().into_owned());
    let file = fs::read(&path).expect("can't read the program");
    let mut pc = match Pc::new(&name, &file, folders, Box::new(host)) {
        Ok(pc) => pc,
        Err(problem) => return println!("{}", problem),
    };
    drop(file);
    pc.verbose = setting("VERBOSE").is_some();
    pc.console = setting("CONSOLE").is_some();
    pc.cpu.slowly = setting("SLOWLY").is_some();
    let trace = setting("TRACE").map(|frame| frame.parse::<u64>().unwrap_or(0));

    let each = setting("EACH").is_some();
    let start = Instant::now();
    let mut last = start;
    let mut last_count = (0, 0);
    let mut times: Vec<Duration> = Vec::new();
    let end = loop {
        pc.trace = trace.map_or(false, |frame| pc.frames >= frame);
        match pc.run() {
            Event::Frame => {
                let now = Instant::now();
                times.push(now - last);
                let frames = pc.frames;
                if each {
                    let (clock, count) = (pc.now(), pc.cpu.count);
                    println!(
                        "frame {}: {:.1} ms, {:.1} ms on the PC's clock, {:.2} million instructions",
                        frames,
                        (now - last).as_secs_f64() * 1000.0,
                        (clock - last_count.0) as f64 / 1e6,
                        (count - last_count.1) as f64 / 1e6,
                    );
                    last_count = (clock, count);
                }
                last = now;
                if let Some(host) = pc.host.any().downcast_mut::<Quiet>() {
                    host.frames = frames;
                }
            },
            event => break format!("{:?}", event),
        }
        if pc.frames >= frames {
            break "enough frames".into()
        }
    };
    let time = start.elapsed().as_secs_f64();
    println!("--- {} after {} frames", end, pc.frames);
    println!(
        "{} instructions in {:.2} s = {:.0} million a second; the PC's clock is at {:.3} s",
        pc.cpu.count,
        time,
        pc.cpu.count as f64 / time / 1e6,
        pc.now() as f64 / 1e9
    );
    if end != "enough frames" {
        print!("{}", pc.describe());
    }
    if setting("CALLS").is_some() {
        let calls = pc.calls().into_iter().map(|(name, n)| format!("{} {}", name, n));
        println!("{}", calls.collect::<Vec<_>>().join(", "));
    }
    if setting("TIMES").is_some() {
        let mut sorted: Vec<f64> = times.iter().map(|time| time.as_secs_f64() * 1000.0).collect();
        sorted.sort_by(f64::total_cmp);
        let [half, most, nearly_all, all] = [0.5, 0.95, 0.99, 1.0].map(|part| {
            sorted.get((sorted.len() as f64 * part) as usize).or(sorted.last()).copied().unwrap_or(0.0)
        });
        println!("milliseconds a frame: half {half:.1}, 95% {most:.1}, 99% {nearly_all:.1}, all {all:.1}");
    }
    if setting("HASH").is_some() {
        const PART: usize = 0x1000_0000;
        let sums = (0..SIZE / PART).map(|n| {
            let start = (n * PART).max(0x1_0000);
            format!("{:016x}", sum(pc.cpu.memory.slice(start as u32, (n + 1) * PART - start)))
        });
        println!("memory: {}", sums.collect::<Vec<_>>().join(" "));
    }
    if let Some(host) = pc.host.any().downcast_mut::<Quiet>() {
        if let Some(path) = setting("SOUND") {
            fs::write(path, wav(host.format, &host.sound)).expect("can't write the sound");
        }
        let block = usize::from(host.format.channels * host.format.bits / 8).max(1);
        println!("sound: {} samples, {:?}, sum {:016x}", host.sound.len() / block, host.format, sum(&host.sound));
    }
}
