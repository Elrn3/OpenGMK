//! The sound of the small PC on its way to the speakers.
//!
//! The program mixes its sounds itself and writes the result a piece at a time, some time before it's due. The pieces
//! go to the thread that plays, where they stand in a line. A piece can come some milliseconds late, because the PC's
//! clock follows the real one only roughly, and the device that plays has a clock of its own. So the line is kept long
//! enough for that and not much longer, by playing a tiny bit faster or slower than the program wants.

use crate::{devtest, game::audio, report};
use minipc::windows::host::SoundFormat;
use std::{
    collections::VecDeque,
    fs::File,
    io::{BufWriter, Write},
    sync::{
        atomic::{AtomicU32, AtomicUsize, Ordering},
        mpsc::{self, Receiver, Sender},
        Arc,
    },
    thread,
};
use udon::{
    session::Session,
    source::{ChannelCount, Sample, SampleRate, Source},
};

/// The left and the right sample of a moment
type Frame = [f32; 2];

/// How much sound there is in a line at least, in seconds, right before the next piece comes. A real PC has more.
const LEAST: f64 = 0.04;
/// How much more it gets after the line has run out, and what's the most
const MORE: f64 = 0.02;
const MOST: f64 = 0.1;
/// A line that's longer than this isn't worth playing out
const TOO_LONG: f64 = 0.5;
/// How long it takes to correct the length of a line, in seconds, and how much the speed may change for that
const CORRECTION: f64 = 10.0;
const SPEED: f64 = 0.003;

/// How many samples count for one that's between them, and into how many steps the distance between two is divided
const TAPS: usize = 32;
const STEPS: usize = 256;

/// What happens on the way, for reports
#[derive(Default)]
struct Counts {
    /// Samples that were sent and haven't been taken
    waiting: AtomicUsize,
    gaps: AtomicU32,
    /// How long the line was at least in the last second, in milliseconds
    length: AtomicU32,
}

/// What the thread that plays is told
enum News {
    Start(Box<Line>),
    /// More sound of a buffer
    Piece(u32, Vec<Frame>),
    Stop(u32),
}

/// Where the program's sound goes
pub struct Speakers {
    output: Option<(Sender<News>, SampleRate)>,
    /// For tests: a file that gets the sound just as the program writes it
    copy: Option<BufWriter<File>>,
    /// The buffers that have a line, and their samples a second
    known: Vec<(u32, u32)>,
    counts: Arc<Counts>,
}


impl Speakers {
    /// `limited` is false if the game runs as fast as it can: nobody could listen to that
    pub fn new(limited: bool) -> Self {
        let counts = Arc::<Counts>::default();
        let mut output = None;
        if limited && !devtest::dummy_audio() {
            match Self::open(counts.clone()) {
                Ok(player) => output = Some(player),
                Err(error) => eprintln!("[pc] there will be no sound: {}", error),
            }
        }
        // (The file with the usual name has what the speakers get)
        let copy = devtest::audio_dump_path().and_then(|path| File::create(path.with_extension("program")).ok());
        Self { output, copy: copy.map(BufWriter::new), known: Vec::new(), counts }
    }

    fn open(counts: Arc<Counts>) -> Result<(Sender<News>, SampleRate), String> {
        let session = Session::new(audio::api()).map_err(|e| format!("{:?}", e))?;
        let device = session.default_output_device().map_err(|e| format!("{:?}", e))?;
        let (channels, rate) = (device.channel_count(), device.sample_rate());
        let (sender, news) = mpsc::channel();
        let player = Player { news, lines: Vec::new(), channels, rate, counts };
        thread::spawn(move || {
            let player = report::SoundTap::new(player);
            let result = session.open_output_stream(device).and_then(|stream| match devtest::audio_dump_path() {
                Some(path) => stream.play(devtest::AudioDump::new(player, &path)),
                None => stream.play(player),
            });
            if let Err(error) = result {
                eprintln!("[pc] the sound has ended: {:?}", error);
            }
        });
        Ok((sender, rate))
    }

    /// Plays more of what a buffer of the program has
    pub fn play(&mut self, buffer: u32, format: SoundFormat, samples: &[u8]) {
        if self.output.is_none() && self.copy.is_none() || format.rate == 0 {
            return
        }
        let frames = frames(format, samples);
        if let Some(file) = &mut self.copy {
            for sample in frames.iter().flatten() {
                let _ = file.write_all(&sample.to_le_bytes());
            }
            // The process can end at any moment, so keep the file complete
            let _ = file.flush();
        }
        let Some((sender, rate)) = &self.output else { return };
        // (If nothing has been taken for a long time, the device doesn't work at the moment)
        if self.counts.waiting.load(Ordering::Relaxed) > 2 * format.rate as usize {
            return
        }
        if !self.known.contains(&(buffer, format.rate)) {
            self.known.retain(|known| known.0 != buffer);
            self.known.push((buffer, format.rate));
            let _ = sender.send(News::Start(Box::new(Line::new(buffer, format.rate, rate.get()))));
        }
        self.counts.waiting.fetch_add(frames.len(), Ordering::Relaxed);
        let _ = sender.send(News::Piece(buffer, frames));
    }

    /// Nothing more comes from a buffer for now
    pub fn stop(&mut self, buffer: u32) {
        self.known.retain(|known| known.0 != buffer);
        if let Some((sender, _)) = &self.output {
            let _ = sender.send(News::Stop(buffer));
        }
    }

    pub fn describe(&self) -> String {
        match &self.output {
            Some((_, rate)) => format!(
                "{} Hz, {} gaps, {} ms in the line at least",
                rate,
                self.counts.gaps.load(Ordering::Relaxed),
                self.counts.length.load(Ordering::Relaxed),
            ),
            None => "none".into(),
        }
    }
}

/// The samples of a piece as numbers from -1 to 1, for two speakers
fn frames(format: SoundFormat, samples: &[u8]) -> Vec<Frame> {
    let size = usize::from(format.bits / 8).max(1);
    let channels = usize::from(format.channels).max(1);
    let number = |bytes: &[u8]| match *bytes {
        [byte] => (f32::from(byte) - 128.0) / 128.0,
        [low, high] => f32::from(i16::from_le_bytes([low, high])) / 32768.0,
        [a, b, c, d] => f32::from_le_bytes([a, b, c, d]),
        _ => 0.0,
    };
    let frame = |bytes: &[u8]| {
        let left = number(&bytes[..size]);
        [left, if channels > 1 { number(&bytes[size..2 * size]) } else { left }]
    };
    samples.chunks_exact(size * channels).map(frame).collect()
}

/// The sound of one buffer of the program that's to be played
struct Line {
    buffer: u32,
    rate: u32,
    /// What comes next. The first ones have been played already, but still count for what's between them and the next.
    frames: VecDeque<Frame>,
    /// Where it is now, from the middle one of the first `TAPS` frames to the one after it
    part: f64,
    /// How many frames there are for one of the device
    step: f64,
    speed: f64,
    /// How much each frame counts, for every step between two of them
    weights: Vec<[f32; TAPS]>,
    /// Whether it has run out, or hasn't started yet
    empty: bool,
    /// How many of the device's samples have been silent since it has run out
    silent: Option<u32>,
    /// Whether nothing more will come
    ending: bool,
    /// How much there should be at least, and how much there was at least since `passed` samples of the device
    least: f64,
    lowest: f64,
    passed: u32,
}

impl Line {
    fn new(buffer: u32, rate: u32, device: u32) -> Self {
        let step = f64::from(rate) / f64::from(device);
        // Higher tones than the device can play would come out as wrong ones
        let highest = (1.0 / step).min(1.0);
        let weights = (0..=STEPS).map(|n| {
            let part = n as f64 / STEPS as f64;
            let weights: [f64; TAPS] = std::array::from_fn(|k| weight(k as f64 - (TAPS / 2 - 1) as f64 - part, highest));
            let sum: f64 = weights.iter().sum();
            weights.map(|weight| (weight / sum) as f32)
        });
        Self {
            buffer,
            rate,
            frames: VecDeque::with_capacity(rate as usize),
            part: 0.0,
            step,
            speed: 1.0,
            weights: weights.collect(),
            empty: true,
            silent: None,
            ending: false,
            least: LEAST,
            lowest: f64::INFINITY,
            passed: 0,
        }
    }

    /// How many seconds of sound there are
    fn length(&self) -> f64 {
        self.frames.len().saturating_sub(TAPS) as f64 / f64::from(self.rate)
    }

    fn add(&mut self, piece: Vec<Frame>, device: u32, counts: &Counts) {
        if self.empty {
            // After half a second, it wasn't just late: the game was paused
            if self.silent.take().map_or(false, |silent| silent < device / 2) {
                self.least = (self.least + MORE).min(MOST);
                counts.gaps.fetch_add(1, Ordering::Relaxed);
            }
            // Some silence first, so that there's always enough from here on
            self.empty = false;
            let before = (self.least * f64::from(self.rate)) as usize;
            self.frames.extend(std::iter::repeat([0.0; 2]).take(TAPS + before));
            (self.lowest, self.passed, self.speed) = (f64::INFINITY, 0, 1.0);
        }
        self.frames.extend(piece);
        if self.length() > TOO_LONG {
            let keep = TAPS + (self.least * f64::from(self.rate)) as usize;
            self.frames.drain(..self.frames.len() - keep);
        }
    }

    /// Adds what this line has for the next samples of the device
    fn play(&mut self, out: &mut [Sample], channels: usize, device: u32, counts: &Counts) {
        if self.empty {
            self.silent = self.silent.map(|silent| silent.saturating_add((out.len() / channels) as u32));
            return
        }
        let step = self.step * self.speed;
        let mut at = 0;
        for out in out.chunks_exact_mut(channels) {
            if at + TAPS >= self.frames.len() {
                // It has run out
                self.frames.clear();
                (self.empty, self.silent, self.part) = (true, Some(0), 0.0);
                return
            }
            let place = self.part * STEPS as f64;
            let (n, between) = (place as usize, place.fract() as f32);
            let (first, second) = (&self.weights[n], &self.weights[n + 1]);
            let mut frame = [0.0; 2];
            for (k, now) in self.frames.range(at..at + TAPS).enumerate() {
                let weight = first[k] + (second[k] - first[k]) * between;
                frame[0] += now[0] * weight;
                frame[1] += now[1] * weight;
            }
            match out {
                [middle] => *middle += (frame[0] + frame[1]) / 2.0,
                [left, right, ..] => {
                    *left += frame[0];
                    *right += frame[1];
                },
                [] => (),
            }
            self.part += step;
            at += self.part as usize;
            self.part = self.part.fract();
        }
        self.frames.drain(..at);
        self.lowest = self.lowest.min(self.length());
        self.passed += (out.len() / channels) as u32;
        if self.passed >= device {
            let wrong = self.lowest - self.least;
            let too_many = (wrong.max(0.0) * f64::from(self.rate)) as usize;
            if self.frames.iter().take(TAPS + too_many).all(|frame| *frame == [0.0; 2]) {
                // Nobody hears that there's less silence. So the line soon has the right length when the game starts.
                self.frames.drain(..too_many);
                self.speed = 1.0;
            } else {
                self.speed = 1.0 + (wrong / CORRECTION).clamp(-SPEED, SPEED);
            }
            counts.length.store((self.lowest * 1000.0) as u32, Ordering::Relaxed);
            (self.lowest, self.passed) = (f64::INFINITY, 0);
        }
    }
}

/// How much a sample counts that's this far away, if tones up to `highest` (1: all that there are) are to be kept
fn weight(distance: f64, highest: f64) -> f64 {
    let half = (TAPS / 2) as f64;
    let x = std::f64::consts::PI * distance;
    let wave = if distance == 0.0 { highest } else { (x * highest).sin() / x };
    // A Blackman window
    let y = std::f64::consts::PI * (distance / half).clamp(-1.0, 1.0);
    wave * (0.42 + 0.5 * y.cos() + 0.08 * (2.0 * y).cos())
}

/// The part in the thread that plays
struct Player {
    news: Receiver<News>,
    lines: Vec<Line>,
    channels: ChannelCount,
    rate: SampleRate,
    counts: Arc<Counts>,
}

impl Source for Player {
    fn channel_count(&self) -> ChannelCount {
        self.channels
    }

    fn sample_rate(&self) -> SampleRate {
        self.rate
    }

    fn write_samples(&mut self, out: &mut [Sample]) -> usize {
        while let Ok(news) = self.news.try_recv() {
            match news {
                News::Start(line) => {
                    self.lines.retain(|known| known.buffer != line.buffer);
                    self.lines.push(*line);
                },
                News::Piece(buffer, piece) => {
                    self.counts.waiting.fetch_sub(piece.len(), Ordering::Relaxed);
                    if let Some(line) = self.lines.iter_mut().find(|line| line.buffer == buffer) {
                        line.add(piece, self.rate.get(), &self.counts);
                    }
                },
                News::Stop(buffer) => {
                    self.lines.iter_mut().filter(|line| line.buffer == buffer).for_each(|line| line.ending = true);
                },
            }
        }
        out.fill(0.0);
        for line in &mut self.lines {
            line.play(out, usize::from(self.channels.get()), self.rate.get(), &self.counts);
        }
        self.lines.retain(|line| !(line.ending && line.empty));
        out.len()
    }

    fn reset(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEVICE: u32 = 48000;
    const PIECE: usize = 1024;

    /// What the device gets in this many hundredths of a second from a program that plays a tone of 441 Hz at this many
    /// samples a second, whose clock goes `fast` times as fast, and whose pieces come this many seconds late. Also how
    /// many gaps there were, and how long the line is at the end.
    fn play(time: usize, rate: u32, fast: f64, late: impl Fn(usize) -> f64) -> (Vec<f32>, u32, f64) {
        let (sender, news) = mpsc::channel();
        let (channels, counts) = (ChannelCount::new(2).unwrap(), Arc::<Counts>::default());
        let device = SampleRate::new(DEVICE).unwrap();
        let mut player = Player { news, lines: Vec::new(), channels, rate: device, counts: counts.clone() };
        sender.send(News::Start(Box::new(Line::new(7, rate, DEVICE)))).unwrap();
        let mut sent = 0;
        let mut left = Vec::new();
        for n in 0..time {
            while (sent * PIECE) as f64 / f64::from(rate) / fast + late(sent) <= n as f64 / 100.0 {
                let tone = |k: usize| {
                    let time = (sent * PIECE + k) as f64 / f64::from(rate);
                    let sample = ((time * 441.0 * std::f64::consts::TAU).sin() * 16384.0) as i16;
                    [sample.to_le_bytes(), [0, 0]].concat()
                };
                let piece: Vec<u8> = (0..PIECE).flat_map(tone).collect();
                let piece = frames(SoundFormat { channels: 2, rate, bits: 16 }, &piece);
                counts.waiting.fetch_add(piece.len(), Ordering::Relaxed);
                sender.send(News::Piece(7, piece)).unwrap();
                sent += 1;
            }
            let mut out = vec![9.0; DEVICE as usize / 100 * 2];
            assert_eq!(player.write_samples(&mut out), out.len());
            assert!(out.chunks(2).all(|frame| frame[1] == 0.0));
            left.extend(out.chunks(2).map(|frame| frame[0]));
        }
        assert_eq!(counts.waiting.load(Ordering::Relaxed), 0);
        let length = player.lines[0].length();
        (left, counts.gaps.load(Ordering::Relaxed), length)
    }

    /// How often the tone goes from below to above 0 in a second
    fn tones(samples: &[f32]) -> f64 {
        let up = |n: &usize| samples[*n] < 0.0 && samples[*n + 1] >= 0.0;
        let ups: Vec<usize> = (0..samples.len() - 1).filter(up).collect();
        (ups.len() - 1) as f64 * f64::from(DEVICE) / (ups[ups.len() - 1] - ups[0]) as f64
    }

    #[test]
    fn a_tone_stays_as_it_is() {
        for rate in [22050, 44100, 48000, 96000] {
            // The pieces come up to 15 ms late
            let (samples, gaps, length) = play(500, rate, 1.0, |n| (n * 7 % 16) as f64 / 1000.0);
            let end = &samples[DEVICE as usize..];
            assert_eq!(gaps, 0);
            assert!((tones(end) - 441.0).abs() < 1.5, "{} Hz: {}", rate, tones(end));
            let most = end.iter().fold(0.0f32, |most, sample| most.max(sample.abs()));
            assert!((most - 0.5).abs() < 0.002, "{} Hz: {}", rate, most);
            // Neighbours never are further from each other than in the tone: nothing jumps
            let step = 0.5 * (441.0 * std::f32::consts::TAU / DEVICE as f32) * 1.02;
            assert!(end.windows(2).all(|two| (two[1] - two[0]).abs() < step), "{} Hz", rate);
            assert!((0.03..0.1).contains(&length), "{} Hz: {}", rate, length);
        }
    }

    #[test]
    fn clocks_that_differ() {
        for fast in [0.9995, 1.0005] {
            let (samples, gaps, length) = play(6000, 44100, fast, |_| 0.0);
            assert_eq!(gaps, 0);
            assert!((LEAST..LEAST + 0.04).contains(&length), "{} times as fast: {}", fast, length);
            assert!((tones(&samples[5 * DEVICE as usize..]) - 441.0 * fast).abs() < 0.5);
        }
    }

    #[test]
    fn silence_is_shortened() {
        let mut line = Line::new(1, 44100, DEVICE);
        let counts = Counts::default();
        // Everything that the buffer has room for at once, and then the rest in time
        line.add(vec![[0.0; 2]; 4 * PIECE], DEVICE, &counts);
        for n in 0..300 {
            line.add(vec![[if n < 100 { 0.0 } else { 0.1 }; 2]; 441], DEVICE, &counts);
            line.play(&mut [0.0; 960], 2, DEVICE, &counts);
        }
        assert!((LEAST..LEAST + 0.02).contains(&line.length()), "{}", line.length());
        assert_eq!(counts.gaps.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn a_piece_that_is_too_late() {
        // Everything stands still for a tenth of a second in the middle: a gap, and a longer line from then on
        let (samples, gaps, _) = play(400, 44100, 1.0, |n| if n > 86 { 0.1 } else { 0.0 });
        assert_eq!(gaps, 1);
        let silent = samples[DEVICE as usize..].iter().filter(|&&sample| sample == 0.0).count();
        assert!((4000..8000).contains(&silent), "{} silent samples", silent);
        // The game was paused for a second: no reason for anything
        assert_eq!(play(400, 44100, 1.0, |n| if n > 86 { 1.0 } else { 0.0 }).1, 0);
    }

    #[test]
    fn formats() {
        let mono = SoundFormat { channels: 1, rate: 8000, bits: 8 };
        assert_eq!(frames(mono, &[0, 128, 192]), [[-1.0; 2], [0.0; 2], [0.5; 2]]);
        let many = SoundFormat { channels: 3, rate: 8000, bits: 32 };
        let samples: Vec<u8> = [0.25f32, -0.5, 9.0].iter().flat_map(|sample| sample.to_le_bytes()).collect();
        assert_eq!(frames(many, &samples), [[0.25, -0.5]]);
    }
}
