//! Sound effects (echo, reverb, filters and so on) for the stand-ins for DLLs that play sound through FMOD Ex. What
//! each effect does and the ranges of its settings follow FMOD Ex's documentation. How FMOD Ex works them out isn't
//! published, so these are well-known methods: Schroeder's and Moorer's reverb with the tuning of Freeverb (Jezar, public
//! domain), second-order filters by bilinear transform, and a phase vocoder to change the pitch.

use std::{
    collections::VecDeque,
    f64::consts::{LN_2, TAU},
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        Arc,
    },
};

type Frame = [f32; 2];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Passes the sound on unchanged
    Nothing,
    LowPass,
    ItLowPass,
    HighPass,
    Echo,
    Flange,
    Distortion,
    Normalize,
    Equalizer,
    PitchShift,
    Chorus,
    Reverb,
    ItEcho,
    Compressor,
    SfxReverb,
    SimpleLowPass,
}

impl Kind {
    /// The effect with a number of FMOD_DSP_TYPE. `old`: as in the versions of FMOD Ex that still have the first kind of
    /// reverb, which is number 13 there and moves the later ones up by one.
    pub fn from_number(number: u32, old: bool) -> Option<Self> {
        Some(match number {
            // The mixer unit does nothing by itself; the oscillator would add a tone
            1 | 2 => Self::Nothing,
            3 => Self::LowPass,
            4 => Self::ItLowPass,
            5 => Self::HighPass,
            6 => Self::Echo,
            7 => Self::Flange,
            8 => Self::Distortion,
            9 => Self::Normalize,
            10 => Self::Equalizer,
            11 => Self::PitchShift,
            12 => Self::Chorus,
            13 if old => Self::Reverb,
            // 13 and 14 (or 14 and 15) are plug-ins
            _ => match number.checked_sub(old.into())? {
                15 => Self::ItEcho,
                16 => Self::Compressor,
                17 => Self::SfxReverb,
                18 => Self::SimpleLowPass,
                // Delay and tremolo, which do nothing until they're set up
                19 | 20 if !old => Self::Nothing,
                _ => return None,
            },
        })
    }

    /// Every setting's lowest, highest and starting value
    pub fn settings(self) -> &'static [(f32, f32, f32)] {
        const PART: (f32, f32, f32) = (0.0, 1.0, 0.5);
        const CUTOFF: (f32, f32, f32) = (1.0, 22000.0, 5000.0);
        match self {
            Self::Nothing => &[],
            // Cutoff in Hz, resonance
            Self::LowPass | Self::HighPass => &[CUTOFF, (1.0, 10.0, 1.0)],
            Self::ItLowPass => &[CUTOFF, (0.0, 127.0, 1.0)],
            Self::SimpleLowPass => &[(10.0, 22000.0, 5000.0)],
            // Delay in ms, what's left of each echo in the next one, highest number of channels, dry and wet volume
            Self::Echo => &[(10.0, 5000.0, 500.0), PART, (0.0, 16.0, 0.0), (0.0, 1.0, 1.0), (0.0, 1.0, 1.0)],
            // Dry and wet volume, depth, rate in Hz
            Self::Flange => &[(0.0, 1.0, 0.45), (0.0, 1.0, 0.55), (0.01, 1.0, 1.0), (0.0, 20.0, 0.1)],
            Self::Distortion => &[PART],
            // Fade time in ms, the level below which nothing is amplified, highest amplification
            Self::Normalize => &[(0.0, 20000.0, 5000.0), (0.0, 1.0, 0.1), (1.0, 100000.0, 20.0)],
            // Centre in Hz, bandwidth in octaves, gain
            Self::Equalizer => &[(20.0, 22000.0, 8000.0), (0.2, 5.0, 1.0), (0.05, 3.0, 1.0)],
            // Pitch, size of the transform, overlap, highest number of channels
            Self::PitchShift => &[(0.5, 2.0, 1.0), (256.0, 4096.0, 1024.0), (1.0, 32.0, 4.0), (0.0, 16.0, 0.0)],
            // Dry volume, that of the three copies, delay in ms, rate in Hz, depth
            Self::Chorus => &[PART, PART, PART, PART, (0.1, 100.0, 40.0), (0.0, 20.0, 0.8), (0.0, 1.0, 0.03)],
            // Room size, damping, wet and dry volume, width, freezes above 0.5
            Self::Reverb => &[PART, PART, (0.0, 1.0, 0.33), (0.0, 1.0, 0.66), (0.0, 1.0, 1.0), (0.0, 1.0, 0.0)],
            // Wet part and feedback in percent, left and right delay in ms, whether the sides change places
            Self::ItEcho => {
                &[(0.0, 100.0, 50.0), (0.0, 100.0, 50.0), (1.0, 2000.0, 500.0), (1.0, 2000.0, 500.0), (0.0, 1.0, 0.0)]
            },
            // Threshold in dB, attack and release in ms, gain in dB
            Self::Compressor => &[(-60.0, 0.0, 0.0), (10.0, 200.0, 50.0), (20.0, 1000.0, 50.0), (0.0, 30.0, 0.0)],
            // Levels are in hundredths of a dB
            Self::SfxReverb => &[
                // Dry level, room level, the same for high frequencies
                (-10000.0, 0.0, 0.0),
                (-10000.0, 0.0, -10000.0),
                (-10000.0, 0.0, 0.0),
                // Decay in seconds, and the part of it that high frequencies take
                (0.1, 20.0, 1.0),
                (0.1, 2.0, 0.5),
                // Level and delay (in seconds) of the first reflections, then those of the reverb after them
                (-10000.0, 1000.0, -10000.0),
                (0.0, 0.3, 0.02),
                (-10000.0, 2000.0, 0.0),
                (0.0, 0.1, 0.04),
                // Diffusion and density in percent
                (0.0, 100.0, 100.0),
                (0.0, 100.0, 100.0),
                // What counts as a high frequency, the room level for low frequencies, and what those are
                (20.0, 20000.0, 5000.0),
                (-10000.0, 0.0, 0.0),
                (20.0, 1000.0, 250.0),
            ],
        }
    }

    fn method(self) -> Box<dyn Method> {
        match self {
            Self::Nothing => Box::new(Passed),
            Self::LowPass => Box::new(Filter { shape: Shape::Low, ..Filter::default() }),
            Self::HighPass => Box::new(Filter { shape: Shape::High, ..Filter::default() }),
            Self::Equalizer => Box::new(Filter { shape: Shape::Peak, ..Filter::default() }),
            Self::ItLowPass => Box::<ItLowPass>::default(),
            Self::SimpleLowPass => Box::<SimpleLowPass>::default(),
            Self::Echo => Box::<Echo>::default(),
            Self::ItEcho => Box::<ItEcho>::default(),
            Self::Flange => Box::<Copies>::default(),
            Self::Chorus => Box::new(Copies { chorus: true, ..Copies::default() }),
            Self::Distortion => Box::<Distortion>::default(),
            Self::Normalize => Box::<Normalize>::default(),
            Self::Compressor => Box::<Compressor>::default(),
            Self::PitchShift => Box::<PitchShift>::default(),
            Self::Reverb => Box::<Freeverb>::default(),
            Self::SfxReverb => Box::<SfxReverb>::default(),
        }
    }
}

/// An effect's settings, shared by the game thread and the effect on the audio thread
pub struct Controls {
    kind: Kind,
    values: Box<[AtomicU32]>,
    /// An effect that isn't active also silences everything that goes through it
    active: AtomicBool,
    bypass: AtomicBool,
    /// Counts the times that the effect was asked to forget what it heard
    resets: AtomicU32,
}

impl Controls {
    pub fn new(kind: Kind) -> Self {
        Self {
            kind,
            values: kind.settings().iter().map(|(_, _, value)| AtomicU32::new(value.to_bits())).collect(),
            active: AtomicBool::new(true),
            bypass: AtomicBool::new(false),
            resets: AtomicU32::new(0),
        }
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }

    pub fn value(&self, setting: usize) -> Option<f32> {
        self.values.get(setting).map(|v| f32::from_bits(v.load(Ordering::Relaxed)))
    }

    /// Changes a setting, keeping it in its range. Returns whether there is such a setting.
    pub fn set_value(&self, setting: usize, value: f32) -> bool {
        let Some(&(min, max, default)) = self.kind.settings().get(setting) else { return false };
        let value = if value.is_nan() { default } else { value.clamp(min, max) };
        self.values[setting].store(value.to_bits(), Ordering::Relaxed);
        true
    }

    pub fn active(&self) -> bool {
        self.active.load(Ordering::Relaxed)
    }

    pub fn set_active(&self, active: bool) {
        self.active.store(active, Ordering::Relaxed);
    }

    pub fn bypass(&self) -> bool {
        self.bypass.load(Ordering::Relaxed)
    }

    pub fn set_bypass(&self, bypass: bool) {
        self.bypass.store(bypass, Ordering::Relaxed);
    }

    pub fn reset(&self) {
        self.resets.fetch_add(1, Ordering::Relaxed);
    }
}

/// An effect at work on the audio thread
pub struct Unit {
    controls: Arc<Controls>,
    rate: f64,
    method: Box<dyn Method>,
    /// The settings that `method` was told about
    settings: Vec<f32>,
    resets: u32,
    frames: Vec<Frame>,
}

impl Unit {
    pub fn new(controls: Arc<Controls>, rate: u32) -> Self {
        let method = controls.kind.method();
        Self { controls, rate: rate.max(1).into(), method, settings: Vec::new(), resets: 0, frames: Vec::new() }
    }

    /// Changes sound in place. Only the first two of its channels are used.
    pub fn process(&mut self, buffer: &mut [f32], channels: usize) {
        if !self.controls.active() {
            buffer.fill(0.0);
            return
        }
        if self.controls.bypass() || self.controls.kind == Kind::Nothing || channels == 0 {
            return
        }
        let resets = self.controls.resets.load(Ordering::Relaxed);
        if self.resets != resets {
            self.resets = resets;
            self.method = self.controls.kind.method();
            self.settings.clear();
        }
        let current = self.controls.values.iter().map(|v| f32::from_bits(v.load(Ordering::Relaxed)));
        if self.settings.is_empty() || !current.clone().eq(self.settings.iter().copied()) {
            self.settings.clear();
            self.settings.extend(current);
            self.method.set(&self.settings, self.rate);
        }
        self.frames.clear();
        self.frames.extend(buffer.chunks_exact(channels).map(|c| [c[0], c[channels.min(2) - 1]]));
        self.method.run(&mut self.frames);
        for (out, frame) in buffer.chunks_exact_mut(channels).zip(&self.frames) {
            if channels == 1 {
                out[0] = (frame[0] + frame[1]) * 0.5;
            } else {
                out[..2].copy_from_slice(frame);
            }
        }
    }
}

trait Method: Send {
    /// Called before the first `run` and whenever a setting has changed
    fn set(&mut self, settings: &[f32], rate: f64);
    fn run(&mut self, frames: &mut [Frame]);
}

/// Leaves out numbers so small that they're slow to work with
fn clean(value: f32) -> f32 {
    if value.abs() < 1e-15 { 0.0 } else { value }
}

/// A volume from hundredths of a dB. The lowest one is silence
fn level(hundredths: f32) -> f32 {
    if hundredths <= -10000.0 { 0.0 } else { 10f32.powf(hundredths / 2000.0) }
}

fn frames_in(ms: f32, rate: f64) -> usize {
    ((f64::from(ms) * rate / 1000.0).round() as usize).max(1)
}

struct Passed;

impl Method for Passed {
    fn set(&mut self, _settings: &[f32], _rate: f64) {}

    fn run(&mut self, _frames: &mut [Frame]) {}
}

// ---- Filters

#[derive(Clone, Copy, Default)]
struct Biquad {
    /// Factors for the input now and the last two times, then for the output of the last two times
    input: [f64; 3],
    output: [f64; 2],
    memory: [[f64; 2]; 2],
}

impl Biquad {
    fn set(&mut self, input: [f64; 3], output: [f64; 3]) {
        self.input = input.map(|v| v / output[0]);
        self.output = [output[1] / output[0], output[2] / output[0]];
    }

    fn run(&mut self, side: usize, x: f64) -> f64 {
        let memory = &mut self.memory[side];
        let y = self.input[0] * x + memory[0];
        memory[0] = self.input[1] * x - self.output[0] * y + memory[1];
        memory[1] = self.input[2] * x - self.output[1] * y;
        y
    }
}

#[derive(Default)]
enum Shape {
    #[default]
    Low,
    High,
    Peak,
}

/// Low-pass and high-pass filters of the fourth order whose resonance makes them ring near the cutoff, and an equalizer
#[derive(Default)]
struct Filter {
    shape: Shape,
    stages: [Biquad; 2],
    count: usize,
}

impl Method for Filter {
    fn set(&mut self, settings: &[f32], rate: f64) {
        let angle = TAU * f64::from(settings[0]).min(rate * 0.49) / rate;
        let (sin, cos) = angle.sin_cos();
        if let Shape::Peak = self.shape {
            let (width, gain) = (f64::from(settings[1]), f64::from(settings[2]).sqrt());
            let alpha = sin * (LN_2 / 2.0 * width * angle / sin).sinh();
            self.stages[0].set(
                [1.0 + alpha * gain, -2.0 * cos, 1.0 - alpha * gain],
                [1.0 + alpha / gain, -2.0 * cos, 1.0 - alpha / gain],
            );
            self.count = 1;
            return
        }
        // The two halves of a Butterworth filter
        for (stage, damping) in self.stages.iter_mut().zip([0.765367, 1.847759]) {
            let alpha = sin / 2.0 * damping / f64::from(settings[1]);
            let output = [1.0 + alpha, -2.0 * cos, 1.0 - alpha];
            match self.shape {
                Shape::High => stage.set([(1.0 + cos) / 2.0, -1.0 - cos, (1.0 + cos) / 2.0], output),
                _ => stage.set([(1.0 - cos) / 2.0, 1.0 - cos, (1.0 - cos) / 2.0], output),
            }
        }
        self.count = 2;
    }

    fn run(&mut self, frames: &mut [Frame]) {
        for stage in &mut self.stages[..self.count] {
            for frame in frames.iter_mut() {
                for (side, sample) in frame.iter_mut().enumerate() {
                    // A little too much for a float to be cut to zero by itself
                    *sample = stage.run(side, f64::from(*sample) + 1e-30) as f32;
                }
            }
        }
    }
}

/// Impulse Tracker's low-pass filter
#[derive(Default)]
struct ItLowPass {
    factors: [f64; 3],
    memory: [[f64; 2]; 2],
}

impl Method for ItLowPass {
    fn set(&mut self, settings: &[f32], rate: f64) {
        let angle = TAU * f64::from(settings[0]).min(rate * 0.49) / rate;
        let damping = 10f64.powf(-f64::from(settings[1]) * 24.0 / 128.0 / 20.0);
        let d = (2.0 * damping - ((1.0 - 2.0 * damping) * angle).min(2.0)) / angle;
        let e = 1.0 / (angle * angle);
        self.factors = [1.0, d + e + e, -e].map(|v| v / (1.0 + d + e));
    }

    fn run(&mut self, frames: &mut [Frame]) {
        for frame in frames {
            for (sample, memory) in frame.iter_mut().zip(&mut self.memory) {
                let input = f64::from(*sample) + 1e-30;
                let value = input * self.factors[0] + memory[0] * self.factors[1] + memory[1] * self.factors[2];
                *memory = [value, memory[0]];
                *sample = value as f32;
            }
        }
    }
}

/// Two resistor-capacitor circuits in a row
#[derive(Default)]
struct SimpleLowPass {
    factor: f64,
    memory: [[f64; 2]; 2],
}

impl Method for SimpleLowPass {
    fn set(&mut self, settings: &[f32], rate: f64) {
        self.factor = 1.0 - (-TAU * f64::from(settings[0]) / rate).exp();
    }

    fn run(&mut self, frames: &mut [Frame]) {
        for frame in frames {
            for (sample, memory) in frame.iter_mut().zip(&mut self.memory) {
                memory[0] += (f64::from(*sample) + 1e-30 - memory[0]) * self.factor;
                memory[1] += (memory[0] - memory[1]) * self.factor;
                *sample = memory[1] as f32;
            }
        }
    }
}

// ---- Echoes

#[derive(Default)]
struct Echo {
    decay: f32,
    dry: f32,
    wet: f32,
    buffer: Vec<Frame>,
    position: usize,
}

impl Method for Echo {
    fn set(&mut self, settings: &[f32], rate: f64) {
        let len = frames_in(settings[0], rate);
        // FMOD makes a new buffer when the delay changes, so the echo starts afresh
        if self.buffer.len() != len {
            self.buffer = vec![[0.0; 2]; len];
            self.position = 0;
        }
        (self.decay, self.dry, self.wet) = (settings[1], settings[3], settings[4]);
    }

    fn run(&mut self, frames: &mut [Frame]) {
        for frame in frames {
            let kept = &mut self.buffer[self.position];
            for (sample, kept) in frame.iter_mut().zip(kept) {
                let echo = *kept;
                *kept = clean(*sample + echo * self.decay);
                *sample = *sample * self.dry + echo * self.wet;
            }
            self.position += 1;
            if self.position == self.buffer.len() {
                self.position = 0;
            }
        }
    }
}

/// Impulse Tracker's echo: each side has a delay of its own
#[derive(Default)]
struct ItEcho {
    wet: f32,
    feedback: f32,
    crossed: bool,
    buffers: [VecDeque<f32>; 2],
}

impl Method for ItEcho {
    fn set(&mut self, settings: &[f32], rate: f64) {
        (self.wet, self.feedback, self.crossed) = (settings[0] / 100.0, settings[1] / 100.0, settings[4] >= 0.5);
        for (buffer, ms) in self.buffers.iter_mut().zip([settings[2], settings[3]]) {
            let len = frames_in(ms, rate);
            if buffer.len() != len {
                *buffer = vec![0.0; len].into();
            }
        }
    }

    fn run(&mut self, frames: &mut [Frame]) {
        for frame in frames {
            let echo = [0, 1].map(|side| self.buffers[side].pop_front().unwrap_or(0.0));
            for side in 0..2 {
                let back = echo[if self.crossed { 1 - side } else { side }];
                self.buffers[side].push_back(clean(frame[side] + back * self.feedback));
                frame[side] = frame[side] * (1.0 - self.wet) + echo[side] * self.wet;
            }
        }
    }
}

/// The last moments of a sound, to be read at any time in the past
#[derive(Default)]
struct Past {
    buffer: Vec<Frame>,
    position: usize,
}

impl Past {
    fn resize(&mut self, len: usize) {
        if self.buffer.len() != len {
            self.buffer = vec![[0.0; 2]; len];
            self.position = 0;
        }
    }

    fn push(&mut self, frame: Frame) {
        self.position = if self.position + 1 < self.buffer.len() { self.position + 1 } else { 0 };
        self.buffer[self.position] = frame;
    }

    /// The sound some frames ago (0: the last one pushed)
    fn whole(&self, ago: usize) -> Frame {
        let len = self.buffer.len();
        self.buffer[(self.position + len - ago.min(len - 1)) % len]
    }

    fn at(&self, ago: f64) -> Frame {
        let whole = ago as usize;
        let part = (ago - whole as f64) as f32;
        let (from, to) = (self.whole(whole), self.whole(whole + 1));
        [from[0] + (to[0] - from[0]) * part, from[1] + (to[1] - from[1]) * part]
    }
}

/// Flange and chorus: copies of the sound that slide back and forth in time
#[derive(Default)]
struct Copies {
    chorus: bool,
    past: Past,
    dry: f32,
    /// Volumes of the copies, each a quarter of a turn behind the one before
    wet: [f32; 3],
    /// The delay in the middle and how far it moves to either side, in frames
    delay: f64,
    depth: f64,
    turn: f64,
    step: f64,
}

impl Method for Copies {
    fn set(&mut self, settings: &[f32], rate: f64) {
        self.dry = settings[0];
        if self.chorus {
            self.wet = [settings[1], settings[2], settings[3]];
            self.delay = f64::from(settings[4]) * rate / 1000.0;
            self.depth = self.delay * f64::from(settings[6]);
            self.step = f64::from(settings[5]) / rate;
            self.past.resize((0.2 * rate) as usize + 4);
        } else {
            self.wet = [settings[1], 0.0, 0.0];
            // The depth is a part of 40 ms
            self.delay = f64::from(settings[2]) * 0.02 * rate;
            self.depth = self.delay;
            self.step = f64::from(settings[3]) / rate;
            self.past.resize((0.04 * rate) as usize + 4);
        }
    }

    fn run(&mut self, frames: &mut [Frame]) {
        for frame in frames {
            self.past.push(*frame);
            let mut out = frame.map(|s| s * self.dry);
            for (i, &wet) in self.wet.iter().enumerate() {
                if wet > 0.0 {
                    // Starts out without a delay when flanging
                    let turn = self.turn + i as f64 * 0.25;
                    let place = if self.chorus { (turn * TAU).sin() } else { -(turn * TAU).cos() };
                    let copy = self.past.at((self.delay + self.depth * place).max(0.0));
                    out[0] += copy[0] * wet;
                    out[1] += copy[1] * wet;
                }
            }
            *frame = out;
            self.turn = (self.turn + self.step).fract();
        }
    }
}

// ---- Loudness

#[derive(Default)]
struct Distortion {
    factor: f32,
}

impl Method for Distortion {
    fn set(&mut self, settings: &[f32], _rate: f64) {
        let amount = settings[0].min(0.99);
        self.factor = 2.0 * amount / (1.0 - amount);
    }

    fn run(&mut self, frames: &mut [Frame]) {
        for sample in frames.iter_mut().flatten() {
            *sample *= (1.0 + self.factor) / (1.0 + self.factor * sample.abs());
        }
    }
}

/// Makes quiet sound louder, a little at a time
struct Normalize {
    fade: f64,
    threshold: f32,
    most: f32,
    gain: f32,
}

impl Default for Normalize {
    fn default() -> Self {
        Self { fade: 0.0, threshold: 0.0, most: 1.0, gain: 1.0 }
    }
}

impl Method for Normalize {
    fn set(&mut self, settings: &[f32], rate: f64) {
        self.fade = f64::from(settings[0]) * rate / 1000.0;
        (self.threshold, self.most) = (settings[1], settings[2]);
    }

    fn run(&mut self, frames: &mut [Frame]) {
        let peak = frames.iter().flatten().fold(0f32, |peak, s| peak.max(s.abs()));
        let mut step = 0.0;
        if peak > self.threshold && peak > 0.0 {
            let wanted = (1.0 / peak).min(self.most);
            let part = (frames.len() as f64 / self.fade.max(1.0)).min(1.0) as f32;
            step = (wanted - self.gain) * part / frames.len() as f32;
        }
        for frame in frames {
            self.gain += step;
            frame.iter_mut().for_each(|s| *s *= self.gain);
        }
    }
}

/// Turns down what's louder than the threshold
struct Compressor {
    threshold: f32,
    attack: f32,
    release: f32,
    makeup: f32,
    gain: f32,
}

impl Default for Compressor {
    fn default() -> Self {
        Self { threshold: 1.0, attack: 1.0, release: 1.0, makeup: 1.0, gain: 1.0 }
    }
}

impl Method for Compressor {
    fn set(&mut self, settings: &[f32], rate: f64) {
        self.threshold = 10f32.powf(settings[0] / 20.0);
        let factor = |ms: f32| (1.0 - (-1000.0 / (f64::from(ms) * rate)).exp()) as f32;
        (self.attack, self.release) = (factor(settings[1]), factor(settings[2]));
        self.makeup = 10f32.powf(settings[3] / 20.0);
    }

    fn run(&mut self, frames: &mut [Frame]) {
        for frame in frames {
            let peak = frame[0].abs().max(frame[1].abs());
            let wanted = if peak > self.threshold { self.threshold / peak } else { 1.0 };
            self.gain += (wanted - self.gain) * if wanted < self.gain { self.attack } else { self.release };
            frame.iter_mut().for_each(|s| *s *= self.gain * self.makeup);
        }
    }
}

// ---- Pitch

/// The fast Fourier transform for one size (a power of two)
#[derive(Default)]
struct Transform {
    order: Vec<u32>,
    turns: Vec<[f32; 2]>,
}

impl Transform {
    fn new(size: usize) -> Self {
        let bits = size.trailing_zeros();
        Self {
            order: (0..size as u32).map(|i| i.reverse_bits() >> (32 - bits)).collect(),
            turns: (0..size / 2)
                .map(|i| {
                    let (sin, cos) = (-TAU * i as f64 / size as f64).sin_cos();
                    [cos as f32, sin as f32]
                })
                .collect(),
        }
    }

    fn run(&self, data: &mut [[f32; 2]]) {
        for (i, &j) in self.order.iter().enumerate() {
            if i < j as usize {
                data.swap(i, j as usize);
            }
        }
        let size = data.len();
        let mut half = 1;
        while half < size {
            let step = size / (half * 2);
            for block in data.chunks_exact_mut(half * 2) {
                let (low, high) = block.split_at_mut(half);
                for ((a, b), turn) in low.iter_mut().zip(high).zip(self.turns.iter().step_by(step)) {
                    let t = [b[0] * turn[0] - b[1] * turn[1], b[0] * turn[1] + b[1] * turn[0]];
                    *b = [a[0] - t[0], a[1] - t[1]];
                    *a = [a[0] + t[0], a[1] + t[1]];
                }
            }
            half *= 2;
        }
    }
}

/// How much the parts of the sound that a pitch is worked out from overlap
const OVERLAP: usize = 4;

/// Changes the pitch but not the speed: the sound is taken apart into frequencies, and each peak among them is moved
/// together with what's around it (the method of Laroche and Dolson)
#[derive(Default)]
struct PitchShift {
    pitch: f64,
    transform: Transform,
    window: Vec<f32>,
    /// The sound that's coming in, and what goes out next
    input: Vec<Frame>,
    output: Vec<Frame>,
    filled: usize,
    work: Vec<[f32; 2]>,
    /// For both sides: the frequencies now and last time, and how far the peak that each belongs to has been turned
    now: [Vec<[f32; 2]>; 2],
    before: [Vec<[f32; 2]>; 2],
    turned: [Vec<f64>; 2],
    moved: [Vec<[f32; 2]>; 2],
}

impl PitchShift {
    fn move_peaks(&mut self, side: usize) {
        let (now, before) = (&self.now[side], &self.before[side]);
        let (moved, turned) = (&mut self.moved[side], &mut self.turned[side]);
        moved.fill([0.0; 2]);
        let last = now.len() - 1;
        let energy = |i: usize| now[i][0] * now[i][0] + now[i][1] * now[i][1];
        // Louder than the two on either side
        let is_peak = |i: usize| {
            let e = energy(i);
            e > 1e-12
                && (1..=2).all(|d| (i < d || energy(i - d) < e) && (i + d > last || energy(i + d) <= e))
        };
        let step = TAU / OVERLAP as f64;
        let mut start = 0;
        let mut peak = (0..=last).find(|&i| is_peak(i));
        while let Some(at) = peak {
            let next = (at + 1..=last).find(|&i| is_peak(i));
            // Reaches to where it's quietest before the next peak
            let end = next.map_or(last + 1, |next| {
                (at + 1..next).min_by(|&a, &b| energy(a).total_cmp(&energy(b))).unwrap_or(next)
            });
            // How far the phase moved on tells the exact frequency (as a multiple of the lowest one)
            let (a, b) = (now[at].map(f64::from), before[at].map(f64::from));
            let ahead = (a[1] * b[0] - a[0] * b[1]).atan2(a[0] * b[0] + a[1] * b[1]) - at as f64 * step;
            let frequency = at as f64 + (ahead - (ahead / TAU).round() * TAU) / step;
            let change = frequency * (self.pitch - 1.0);
            let turn = (turned[at] + change * step) % TAU;
            // It can only be moved by whole steps, so the rest is made up for in the middle of the window
            let whole = change.round();
            let (sin, cos) = (turn + (change - whole) * TAU / 2.0).sin_cos();
            let (sin, cos) = (sin as f32, cos as f32);
            for i in start..end {
                if let Some(out) = usize::try_from(i as i64 + whole as i64).ok().and_then(|to| moved.get_mut(to)) {
                    out[0] += now[i][0] * cos - now[i][1] * sin;
                    out[1] += now[i][0] * sin + now[i][1] * cos;
                }
            }
            turned[start..end].fill(turn);
            start = end;
            peak = next;
        }
        moved[0][1] = 0.0;
        moved[last][1] = 0.0;
        self.before[side].copy_from_slice(&self.now[side]);
    }

    fn part(&mut self) {
        let size = self.input.len();
        let hop = size / OVERLAP;
        let half = size / 2;
        // Left and right are transformed together, as the real and imaginary part
        for ((work, input), window) in self.work.iter_mut().zip(&self.input).zip(&self.window) {
            *work = [input[0] * window, input[1] * window];
        }
        self.transform.run(&mut self.work);
        for i in 0..=half {
            let (a, b) = (self.work[i], self.work[(size - i) % size]);
            self.now[0][i] = [(a[0] + b[0]) / 2.0, (a[1] - b[1]) / 2.0];
            self.now[1][i] = [(a[1] + b[1]) / 2.0, (b[0] - a[0]) / 2.0];
        }
        for side in 0..2 {
            self.move_peaks(side);
        }
        // Back again: the inverse transform is the same one with the signs of the imaginary parts turned around
        for i in 0..size {
            let (from, sign) = if i <= half { (i, 1.0) } else { (size - i, -1.0) };
            let (left, right) = (self.moved[0][from], self.moved[1][from]);
            self.work[i] = [left[0] - right[1] * sign, -(left[1] * sign + right[0])];
        }
        self.transform.run(&mut self.work);
        // The squared windows add up to 1.5
        let scale = 1.0 / (1.5 * size as f32);
        for ((out, work), window) in self.output.iter_mut().zip(&self.work).zip(&self.window) {
            out[0] += work[0] * window * scale;
            out[1] -= work[1] * window * scale;
        }
        self.input.copy_within(hop.., 0);
        self.filled = size - hop;
    }
}

impl Method for PitchShift {
    fn set(&mut self, settings: &[f32], _rate: f64) {
        self.pitch = settings[0].into();
        let size = (settings[1] as usize).next_power_of_two().clamp(256, 4096);
        if self.input.len() != size {
            self.transform = Transform::new(size);
            self.window = (0..size).map(|i| (0.5 - 0.5 * (TAU * i as f64 / size as f64).cos()) as f32).collect();
            self.input = vec![[0.0; 2]; size];
            self.output = vec![[0.0; 2]; size];
            self.filled = size - size / OVERLAP;
            self.work = vec![[0.0; 2]; size];
            self.now = [vec![[0.0; 2]; size / 2 + 1], vec![[0.0; 2]; size / 2 + 1]];
            self.before = self.now.clone();
            self.moved = self.now.clone();
            self.turned = [vec![0.0; size / 2 + 1], vec![0.0; size / 2 + 1]];
        }
    }

    fn run(&mut self, frames: &mut [Frame]) {
        let hop = self.input.len() / OVERLAP;
        let start = self.input.len() - hop;
        for frame in frames {
            self.input[self.filled] = *frame;
            *frame = self.output[self.filled - start];
            self.filled += 1;
            if self.filled == self.input.len() {
                self.output.copy_within(hop.., 0);
                self.output[start..].fill([0.0; 2]);
                self.part();
            }
        }
    }
}

// ---- Reverb

/// Freeverb's lengths in frames at 44100 Hz; the right side's are longer
const COMBS: [usize; 8] = [1116, 1188, 1277, 1356, 1422, 1491, 1557, 1617];
const ALL_PASSES: [usize; 4] = [556, 441, 341, 225];
const SPREAD: usize = 23;

/// An echo that loses high frequencies each time
#[derive(Default)]
struct Comb {
    buffer: Vec<f32>,
    position: usize,
    kept: f32,
    feedback: f32,
    damping: f32,
}

impl Comb {
    fn run(&mut self, input: f32) -> f32 {
        let output = self.buffer[self.position];
        self.kept = clean(output * (1.0 - self.damping) + self.kept * self.damping);
        self.buffer[self.position] = clean(input + self.kept * self.feedback);
        self.position = if self.position + 1 < self.buffer.len() { self.position + 1 } else { 0 };
        output
    }
}

/// Spreads sound over time but leaves every frequency as loud as it is
#[derive(Default)]
struct AllPass {
    buffer: Vec<f32>,
    position: usize,
}

impl AllPass {
    fn run(&mut self, input: f32, factor: f32) -> f32 {
        let kept = self.buffer[self.position];
        let value = clean(input + kept * factor);
        self.buffer[self.position] = value;
        self.position = if self.position + 1 < self.buffer.len() { self.position + 1 } else { 0 };
        kept - value * factor
    }
}

#[derive(Default)]
struct Tank {
    combs: [[Comb; 8]; 2],
    all_passes: [[AllPass; 4]; 2],
}

impl Tank {
    fn resize(&mut self, rate: f64) {
        let len = |frames: usize, side: usize| (((frames + side * SPREAD) as f64 * rate / 44100.0) as usize).max(1);
        for side in 0..2 {
            for (comb, frames) in self.combs[side].iter_mut().zip(COMBS) {
                comb.buffer.resize(len(frames, side), 0.0);
                comb.position = comb.position.min(comb.buffer.len() - 1);
            }
            for (pass, frames) in self.all_passes[side].iter_mut().zip(ALL_PASSES) {
                pass.buffer.resize(len(frames, side), 0.0);
                pass.position = pass.position.min(pass.buffer.len() - 1);
            }
        }
    }

    fn run(&mut self, input: f32, diffusion: f32) -> Frame {
        [0, 1].map(|side| {
            let sum = self.combs[side].iter_mut().map(|comb| comb.run(input)).sum();
            self.all_passes[side].iter_mut().fold(sum, |value, pass| pass.run(value, diffusion))
        })
    }
}

/// The first kind of reverb, which has Freeverb's settings
#[derive(Default)]
struct Freeverb {
    tank: Tank,
    gain: f32,
    dry: f32,
    /// How much of its own and of the other side's reverb each side gets
    wet: [f32; 2],
}

impl Method for Freeverb {
    fn set(&mut self, settings: &[f32], rate: f64) {
        let &[room, damping, wet, dry, width, mode] = settings else { return };
        let frozen = mode >= 0.5;
        self.tank.resize(rate);
        for comb in self.tank.combs.iter_mut().flatten() {
            (comb.feedback, comb.damping) = if frozen { (1.0, 0.0) } else { (room * 0.28 + 0.7, damping * 0.4) };
        }
        self.gain = if frozen { 0.0 } else { 0.03 };
        self.dry = dry;
        self.wet = [wet * 3.0 * (width / 2.0 + 0.5), wet * 3.0 * (0.5 - width / 2.0)];
    }

    fn run(&mut self, frames: &mut [Frame]) {
        for frame in frames {
            let [left, right] = self.tank.run((frame[0] + frame[1]) * 0.5 * self.gain, 0.5);
            frame[0] = frame[0] * self.dry + left * self.wet[0] + right * self.wet[1];
            frame[1] = frame[1] * self.dry + right * self.wet[0] + left * self.wet[1];
        }
    }
}

/// The place of the pole of a one-pole low-pass filter that turns a frequency (as an angle) down to `gain`
fn pole(gain: f64, angle: f64) -> f64 {
    let square = gain * gain;
    if square >= 0.9999 {
        return 0.0
    }
    let middle = 1.0 - square * angle.cos();
    ((middle - (middle * middle - (1.0 - square).powi(2)).max(0.0).sqrt()) / (1.0 - square)).clamp(0.0, 0.9999)
}

/// Reflections at some frames after the first, with their volumes on both sides
const REFLECTIONS: [(f64, Frame); 6] = [
    (0.0, [0.62, 0.31]),
    (0.0043, [0.24, 0.58]),
    (0.0091, [0.47, 0.28]),
    (0.0137, [0.21, 0.44]),
    (0.0189, [0.36, 0.22]),
    (0.0263, [0.17, 0.31]),
];

/// The reverb with settings like those of the I3DL2 standard
#[derive(Default)]
struct SfxReverb {
    tank: Tank,
    past: Past,
    dry: f32,
    reflections: f32,
    reverb: f32,
    /// Frames until the reflections and the reverb begin
    delays: [usize; 2],
    places: [usize; 6],
    diffusion: f32,
    /// The room's filters for high and low frequencies
    high_pole: f32,
    high: f32,
    low_factor: f32,
    low_gain: f32,
    low: f32,
}

impl Method for SfxReverb {
    fn set(&mut self, settings: &[f32], rate: f64) {
        let &[dry, room, room_high, decay, high_ratio, reflections, first, reverb, late, diffusion, _, high, room_low, low] =
            settings
        else {
            return
        };
        self.tank.resize(rate);
        let angle = TAU * f64::from(high).min(rate * 0.49) / rate;
        // What's left after each round, so that it's 60 dB quieter after the decay time
        let left = |frames: usize, seconds: f32| 10f64.powf(-3.0 * frames as f64 / rate / f64::from(seconds));
        let mut energy = 0.0;
        for comb in self.tank.combs.iter_mut().flatten() {
            let len = comb.buffer.len();
            let feedback = left(len, decay);
            comb.feedback = feedback as f32;
            comb.damping = pole(left(len, decay * high_ratio) / feedback, angle) as f32;
            energy += 1.0 / (1.0 - feedback * feedback) / 2.0;
        }
        // At 0 dB the reverb of a sound has the same energy as the sound
        self.reverb = level(reverb) * level(room) / energy.sqrt() as f32;
        let sum: f32 = REFLECTIONS.iter().map(|(_, gains)| (gains[0] * gains[0] + gains[1] * gains[1]) / 2.0).sum();
        self.reflections = level(reflections) * level(room) / sum.sqrt();
        self.dry = level(dry);
        self.past.resize((0.45 * rate) as usize);
        let first = f64::from(first) * rate;
        self.delays = [first.round() as usize, (first + f64::from(late) * rate).round() as usize];
        self.places = REFLECTIONS.map(|(seconds, _)| self.delays[0] + (seconds * rate) as usize);
        self.diffusion = 0.6 * diffusion / 100.0;
        self.high_pole = pole(level(room_high).into(), angle) as f32;
        self.low_factor = (1.0 - (-TAU * f64::from(low) / rate).exp()) as f32;
        self.low_gain = level(room_low) - 1.0;
    }

    fn run(&mut self, frames: &mut [Frame]) {
        for frame in frames {
            let input = (frame[0] + frame[1]) * 0.5;
            self.high = clean(input * (1.0 - self.high_pole) + self.high * self.high_pole);
            self.low = clean(self.low + (self.high - self.low) * self.low_factor);
            self.past.push([self.high + self.low * self.low_gain, 0.0]);
            let mut out = frame.map(|s| s * self.dry);
            if self.reflections > 0.0 {
                for (&place, (_, gains)) in self.places.iter().zip(&REFLECTIONS) {
                    let value = self.past.whole(place)[0] * self.reflections;
                    out[0] += value * gains[0];
                    out[1] += value * gains[1];
                }
            }
            let late = self.tank.run(self.past.whole(self.delays[1])[0], self.diffusion);
            out[0] += late[0] * self.reverb;
            out[1] += late[1] * self.reverb;
            *frame = out;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48000;
    const KINDS: [Kind; 16] = [
        Kind::Nothing,
        Kind::LowPass,
        Kind::ItLowPass,
        Kind::HighPass,
        Kind::Echo,
        Kind::Flange,
        Kind::Distortion,
        Kind::Normalize,
        Kind::Equalizer,
        Kind::PitchShift,
        Kind::Chorus,
        Kind::Reverb,
        Kind::ItEcho,
        Kind::Compressor,
        Kind::SfxReverb,
        Kind::SimpleLowPass,
    ];

    fn unit(kind: Kind, settings: &[(usize, f32)]) -> (Unit, Arc<Controls>) {
        let controls = Arc::new(Controls::new(kind));
        for &(setting, value) in settings {
            assert!(controls.set_value(setting, value));
        }
        (Unit::new(controls.clone(), RATE), controls)
    }

    /// Runs stereo sound through an effect, 480 frames at a time
    fn run(unit: &mut Unit, sound: &[f32]) -> Vec<f32> {
        let mut out = sound.to_vec();
        out.chunks_mut(960).for_each(|block| unit.process(block, 2));
        out
    }

    fn tone(frequency: f32, volume: f32, frames: usize) -> Vec<f32> {
        (0..frames * 2).map(|i| (TAU as f32 * frequency * (i / 2) as f32 / RATE as f32).sin() * volume).collect()
    }

    /// How loud one frequency is on the left side (1: a full sine wave)
    fn loudness(sound: &[f32], frequency: f64) -> f64 {
        let frames = sound.len() / 2;
        let (mut re, mut im) = (0.0, 0.0);
        for (i, frame) in sound.chunks_exact(2).enumerate() {
            let window = 0.5 - 0.5 * (TAU * i as f64 / frames as f64).cos();
            let (sin, cos) = (TAU * frequency * i as f64 / f64::from(RATE)).sin_cos();
            re += f64::from(frame[0]) * cos * window;
            im += f64::from(frame[0]) * sin * window;
        }
        re.hypot(im) * 4.0 / frames as f64
    }

    /// The gain of an effect at one frequency, once it has settled
    fn gain(kind: Kind, settings: &[(usize, f32)], frequency: f32) -> f64 {
        let out = run(&mut unit(kind, settings).0, &tone(frequency, 0.25, 48000));
        loudness(&out[48000..], frequency.into()) * 4.0
    }

    fn close(a: f64, b: f64, by: f64) {
        assert!((a - b).abs() <= by, "{a} instead of {b}");
    }

    #[test]
    fn numbers() {
        assert_eq!(Kind::from_number(6, true), Some(Kind::Echo));
        assert_eq!(Kind::from_number(6, false), Some(Kind::Echo));
        assert_eq!(Kind::from_number(13, true), Some(Kind::Reverb));
        assert_eq!(Kind::from_number(13, false), None);
        assert_eq!((Kind::from_number(14, true), Kind::from_number(15, true)), (None, None));
        assert_eq!((Kind::from_number(17, false), Kind::from_number(18, true)), (Some(Kind::SfxReverb), Some(Kind::SfxReverb)));
        assert_eq!(Kind::from_number(18, false), Some(Kind::SimpleLowPass));
        assert_eq!(Kind::from_number(19, true), Some(Kind::SimpleLowPass));
        assert_eq!((Kind::from_number(0, false), Kind::from_number(21, false), Kind::from_number(20, true)), (None, None, None));
    }

    #[test]
    fn settings_stay_in_their_range() {
        let (_, controls) = unit(Kind::SfxReverb, &[(1, 0.7), (3, 100.0)]);
        assert_eq!((controls.value(1), controls.value(3), controls.value(14)), (Some(0.0), Some(20.0), None));
        assert!(!controls.set_value(14, 0.0));
        assert!(controls.set_value(3, f32::NAN));
        assert_eq!(controls.value(3), Some(1.0));
        for kind in KINDS {
            assert!(kind.settings().iter().all(|(min, max, value)| min <= value && value <= max));
        }
    }

    #[test]
    fn filters() {
        let cutoff = [(0, 1000.0)];
        // A Butterworth filter halves the energy at its cutoff and falls by 24 dB per octave
        close(gain(Kind::LowPass, &cutoff, 100.0), 1.0, 0.01);
        close(gain(Kind::LowPass, &cutoff, 1000.0), 0.707, 0.01);
        close(gain(Kind::LowPass, &cutoff, 4000.0), 0.0039, 0.0008);
        close(gain(Kind::LowPass, &[(0, 1000.0), (1, 3.0)], 1000.0), 0.707 * 9.0, 0.1);
        close(gain(Kind::HighPass, &cutoff, 10000.0), 1.0, 0.01);
        close(gain(Kind::HighPass, &cutoff, 1000.0), 0.707, 0.01);
        close(gain(Kind::HighPass, &cutoff, 250.0), 0.0039, 0.0008);
        close(gain(Kind::ItLowPass, &cutoff, 50.0), 1.0, 0.02);
        assert!(gain(Kind::ItLowPass, &cutoff, 8000.0) < 0.05);
        close(gain(Kind::SimpleLowPass, &cutoff, 50.0), 1.0, 0.01);
        close(gain(Kind::SimpleLowPass, &cutoff, 1000.0), 0.5, 0.02);
        assert!(gain(Kind::SimpleLowPass, &cutoff, 10000.0) < 0.02);
        close(gain(Kind::Equalizer, &cutoff, 1000.0), 1.0, 0.001);
        close(gain(Kind::Equalizer, &[(0, 1000.0), (2, 3.0)], 1000.0), 3.0, 0.02);
        close(gain(Kind::Equalizer, &[(0, 1000.0), (2, 3.0)], 60.0), 1.0, 0.02);
    }

    #[test]
    fn echoes() {
        let mut click = vec![0.0; 2 * 48000];
        (click[0], click[1]) = (1.0, 0.5);
        let out = run(&mut unit(Kind::Echo, &[(0, 100.0), (1, 0.25), (3, 0.5), (4, 0.8)]).0, &click);
        for (i, frame) in out.chunks_exact(2).enumerate() {
            let expected = match i {
                0 => 0.5,
                4800 => 0.8,
                9600 => 0.2,
                14400 => 0.05,
                _ if i % 4800 == 0 => continue,
                _ => 0.0,
            };
            assert!((frame[0] - expected).abs() < 1e-6 && (frame[1] - expected / 2.0).abs() < 1e-6, "{i}: {frame:?}");
        }
        let out = run(&mut unit(Kind::ItEcho, &[(0, 40.0), (1, 50.0), (2, 10.0), (3, 20.0), (4, 1.0)]).0, &click);
        let at = |ms: usize| [out[ms * 96], out[ms * 96 + 1]];
        // Each side's echo comes back on the other one
        assert_eq!((at(0), at(5)), ([0.6, 0.3], [0.0, 0.0]));
        assert!((at(10)[0] - 0.4).abs() < 1e-6 && (at(20)[1] - 0.2).abs() < 1e-6);
        assert!((at(30)[0] - 0.4 * 0.25).abs() < 1e-6 && (at(30)[1] - 0.4 * 0.5).abs() < 1e-6);
    }

    #[test]
    fn copies() {
        let mut click = vec![0.0; 2 * 9600];
        (click[0], click[1]) = (1.0, 1.0);
        // Without moving, a chorus is three copies in the same place
        let out = run(&mut unit(Kind::Chorus, &[(0, 1.0), (1, 0.5), (2, 0.25), (3, 0.125), (4, 10.0), (6, 0.0)]).0, &click);
        assert!((out[0] - 1.0).abs() < 1e-6 && (out[960] - 0.875).abs() < 1e-6);
        assert!((out.iter().sum::<f32>() - 2.0 * 1.875).abs() < 1e-5);
        // A flange starts on top of the sound itself
        let out = run(&mut unit(Kind::Flange, &[]).0, &tone(440.0, 0.5, 4800));
        assert!(out[..200].iter().zip(tone(440.0, 0.5, 100)).all(|(a, b)| (a - b).abs() < 0.01));
        let out = run(&mut unit(Kind::Flange, &[(3, 5.0)]).0, &tone(440.0, 0.5, 48000));
        assert!(out.iter().all(|s| s.abs() <= 0.51));
    }

    #[test]
    fn loudness_effects() {
        let sound = tone(300.0, 0.25, 48000);
        assert_eq!(run(&mut unit(Kind::Distortion, &[(0, 0.0)]).0, &sound), sound);
        let out = run(&mut unit(Kind::Distortion, &[(0, 0.5)]).0, &[1.0, -1.0, 0.25, 0.0]);
        assert!((out[0] - 1.0).abs() < 1e-6 && (out[1] + 1.0).abs() < 1e-6 && (out[2] - 0.5).abs() < 1e-6);
        let peak = |sound: &[f32]| f64::from(sound.iter().fold(0f32, |m, s| m.max(s.abs())));
        let end = 2 * 43200..;
        let out = run(&mut unit(Kind::Normalize, &[(0, 100.0)]).0, &sound);
        close(peak(&out[end.clone()]), 1.0, 0.01);
        let out = run(&mut unit(Kind::Normalize, &[(0, 100.0), (2, 2.0)]).0, &sound);
        close(peak(&out[end.clone()]), 0.5, 0.01);
        let out = run(&mut unit(Kind::Normalize, &[(0, 100.0), (1, 0.3)]).0, &sound);
        close(peak(&out[end.clone()]), 0.25, 0.001);
        // 20 dB below full is 0.1; quieter sound isn't touched
        let out = run(&mut unit(Kind::Compressor, &[(0, -20.0)]).0, &tone(300.0, 0.05, 48000));
        close(peak(&out), 0.05, 0.0001);
        let out = run(&mut unit(Kind::Compressor, &[(0, -20.0), (3, 6.0)]).0, &sound);
        assert!(peak(&out[end]) < 0.4 && peak(&out[end_of(0)]) > 0.2);
    }

    fn end_of(start: usize) -> std::ops::Range<usize> {
        start..start + 2000
    }

    #[test]
    fn pitches() {
        let sound = tone(440.0, 0.5, 48000);
        for size in [256.0, 1024.0, 4096.0] {
            for (pitch, frequency) in [(1.0, 440.0), (2.0, 880.0), (0.5, 220.0), (1.25, 550.0)] {
                if size == 256.0 && pitch < 1.0 {
                    continue
                }
                let out = run(&mut unit(Kind::PitchShift, &[(0, pitch), (1, size)]).0, &sound);
                let out = &out[48000..];
                let loud = loudness(out, frequency);
                assert!(loud > 0.35 && loud < 0.65, "{size} x{pitch}: {loud}");
                if pitch != 1.0 {
                    assert!(loudness(out, 440.0) < 0.05);
                }
            }
        }
        // Both sides stay apart
        let mut sides = tone(500.0, 0.5, 48000);
        sides.iter_mut().skip(1).step_by(2).for_each(|s| *s = 0.0);
        let out = run(&mut unit(Kind::PitchShift, &[(0, 1.5)]).0, &sides);
        assert!(out[48000..].chunks_exact(2).all(|f| f[1].abs() < 0.001));
        close(loudness(&out[48000..], 750.0), 0.5, 0.1);
    }

    #[test]
    fn reverbs() {
        let mut click = vec![0.0; 2 * 96000];
        (click[0], click[1]) = (1.0, 1.0);
        let energy = |sound: &[f32]| sound.iter().map(|s| f64::from(*s) * f64::from(*s)).sum::<f64>() / 2.0;
        // As it starts out, the room is silent
        let out = run(&mut unit(Kind::SfxReverb, &[]).0, &click);
        assert_eq!(out, click);
        // Without the dry sound, a room that keeps its high frequencies gives back as much as came in
        let settings = [(0, -10000.0), (1, 0.0), (3, 1.0), (4, 1.0)];
        let out = run(&mut unit(Kind::SfxReverb, &settings).0, &click);
        close(energy(&out), 1.0, 0.15);
        // Nothing before both delays (0.02 and 0.04 s) and the shortest way through
        assert!(out[..2 * 2880].iter().all(|s| *s == 0.0));
        // A second later it's 60 dB quieter
        let part = |from: usize| energy(&out[from * 2..(from + 4800) * 2]);
        close(10.0 * (part(4800 + 48000) / part(4800)).log10(), -60.0, 3.0);
        let quiet = run(&mut unit(Kind::SfxReverb, &[(0, -10000.0), (1, -1200.0), (4, 1.0)]).0, &click);
        close(10.0 * (energy(&quiet) / energy(&out)).log10(), -12.0, 0.1);
        // High frequencies disappear sooner
        let ring = |settings: &[(usize, f32)], frequency| {
            let out = run(&mut unit(Kind::SfxReverb, settings).0, &click);
            loudness(&out[24000..72000], frequency)
        };
        let half = [(0, -10000.0), (1, 0.0), (3, 1.0), (4, 0.2)];
        assert!(ring(&half, 6000.0) < ring(&settings, 6000.0) * 0.3);
        // Only reflections
        let out = run(&mut unit(Kind::SfxReverb, &[(0, -10000.0), (1, 0.0), (5, 0.0), (7, -10000.0)]).0, &click);
        close(energy(&out), 1.0, 0.01);
        assert!(out[2 * 960] > 0.0 && out[..2 * 960].iter().all(|s| *s == 0.0));

        let out = run(&mut unit(Kind::Reverb, &[]).0, &click);
        assert!((out[0] - 0.66).abs() < 1e-6 && energy(&out[1000..]) > 1e-4);
    }

    #[test]
    fn switching_off() {
        let sound = tone(440.0, 0.5, 960);
        let (mut effect, controls) = unit(Kind::Echo, &[(0, 10.0)]);
        controls.set_bypass(true);
        assert_eq!(run(&mut effect, &sound), sound);
        controls.set_bypass(false);
        assert_ne!(run(&mut effect, &sound), sound);
        controls.set_active(false);
        assert!(run(&mut effect, &sound).iter().all(|s| *s == 0.0));
        controls.set_active(true);
        assert!(run(&mut effect, &[0.0; 960]).iter().any(|s| *s != 0.0));
        controls.reset();
        assert!(run(&mut effect, &[0.0; 960]).iter().all(|s| *s == 0.0));
    }

    #[test]
    fn any_setting_works() {
        let mut random = 1u32;
        let mut next = || {
            random = random.wrapping_mul(1664525).wrapping_add(1013904223);
            (random >> 8) as f32 / 16777216.0
        };
        for kind in KINDS {
            for rate in [8000, 48000, 192000] {
                let controls = Arc::new(Controls::new(kind));
                let mut effect = Unit::new(controls.clone(), rate);
                for round in 0..24 {
                    for (i, (min, max, _)) in kind.settings().iter().enumerate() {
                        let value = match round {
                            0 => *min,
                            1 => *max,
                            _ if next() < 0.5 => continue,
                            _ => min + (max - min) * next(),
                        };
                        controls.set_value(i, value);
                    }
                    let channels = [1, 2, 6][round % 3];
                    let mut block: Vec<f32> = (0..channels * (1 + (next() * 700.0) as usize)).map(|_| next() * 2.0 - 1.0).collect();
                    effect.process(&mut block, channels);
                    assert!(block.iter().all(|s| s.is_finite()), "{kind:?}");
                }
            }
        }
        Unit::new(Arc::new(Controls::new(Kind::Echo)), 48000).process(&mut [], 2);
    }
}
