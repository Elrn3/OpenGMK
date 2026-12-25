//! Tracker music (MOD and XM files) for the re-implemented audio DLLs; FMOD plays these too. Such a file holds short
//! samples and a score that says when and how to play them, so it's played by a small synthesizer. Written from the
//! descriptions of the formats: XM files follow FastTracker 2 and MOD files ProTracker, the programs most of them were
//! made with.

use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicU32, Ordering},
        Arc,
    },
};

/// Frames per second (what FMOD mixes at unless a program asks for something else)
pub const RATE: u32 = 48000;
/// Songs are cut off here, as a score can be made to never end
const MAX_FRAMES: u64 = RATE as u64 * 60 * 60;
/// How often a sample's frames play per second at C-4, and that note's period (a period is 1 / frequency)
const C4_RATE: f64 = 8363.0;
const C4_PERIOD: f64 = 1712.0;
/// Frames that a change of volume takes, so that it doesn't click
const RAMP: u32 = 64;
/// How loud a channel at full volume is
const GAIN: f32 = 0.35;

/// The Amiga's periods, a quarter of the ones used here, for the three octaves from C-3 on
#[rustfmt::skip]
const AMIGA: [i32; 36] = [
    856, 808, 762, 720, 678, 640, 604, 570, 538, 508, 480, 453,
    428, 404, 381, 360, 339, 320, 302, 285, 269, 254, 240, 226,
    214, 202, 190, 180, 170, 160, 151, 143, 135, 127, 120, 113,
];

const NOTES: u8 = 96;
const KEY_OFF: u8 = 97;

pub struct Module {
    /// Follows ProTracker instead of FastTracker 2
    protracker: bool,
    /// Whether periods stand for steps of pitch rather than for wavelengths
    linear: bool,
    /// The periods that slides stay between
    periods: (i32, i32),
    /// Where each channel starts out between left (0) and right (255)
    pan: Vec<u8>,
    orders: Vec<u8>,
    /// The order that the song goes on from after its end
    restart: usize,
    patterns: Vec<Pattern>,
    instruments: Vec<Instrument>,
    speed: u32,
    tempo: u32,
    /// The volumes that a game gave to the channels
    volumes: Vec<AtomicU32>,
    pub total_frames: u64,
    /// The frame that the song goes back to at its end
    pub loop_start: u64,
}

struct Pattern {
    rows: usize,
    cells: Vec<Cell>,
}

#[derive(Clone, Copy, Default)]
struct Cell {
    /// 0 for none, 1 (C-0) to 96, or KEY_OFF
    note: u8,
    instrument: u8,
    volume: u8,
    effect: u8,
    param: u8,
}

#[derive(Default)]
struct Instrument {
    samples: Vec<Sample>,
    /// The sample that each note plays
    map: Vec<u8>,
    volumes: Envelope,
    pans: Envelope,
    fade: i32,
    vibrato: AutoVibrato,
}

#[derive(Default)]
struct Sample {
    /// The frames, with a loop that goes back and forth unrolled into one that only goes forward, and one more frame
    /// to interpolate towards
    data: Vec<f32>,
    /// Frames until the sample ends or goes back by `loop_len` frames (0: no loop)
    end: usize,
    loop_len: usize,
    volume: i32,
    pan: i32,
    /// In 128ths of a semitone
    finetune: i32,
    /// Semitones
    relative: i32,
}

#[derive(Default)]
struct Envelope {
    on: bool,
    sustain: Option<usize>,
    looped: Option<(usize, usize)>,
    /// Ticks and values (0 to 64)
    points: Vec<(i32, i32)>,
}

#[derive(Default)]
struct AutoVibrato {
    kind: u8,
    sweep: i32,
    depth: i32,
    rate: u8,
}

fn byte(data: &[u8], pos: usize) -> Option<u8> {
    data.get(pos).copied()
}

fn word(data: &[u8], pos: usize) -> Option<usize> {
    data.get(pos..pos.checked_add(2)?).map(|b| usize::from(u16::from_le_bytes([b[0], b[1]])))
}

fn word_be(data: &[u8], pos: usize) -> Option<usize> {
    data.get(pos..pos.checked_add(2)?).map(|b| usize::from(u16::from_be_bytes([b[0], b[1]])))
}

fn dword(data: &[u8], pos: usize) -> Option<usize> {
    data.get(pos..pos.checked_add(4)?).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
}

/// How many channels a MOD file has, by the letters that tell its kind
fn mod_channels(bytes: &[u8]) -> Option<usize> {
    let tag = bytes.get(1080..1084)?;
    let digit = |b: u8| b.is_ascii_digit().then(|| usize::from(b - b'0'));
    let count = match tag {
        b"M.K." | b"M!K!" | b"M&K!" | b"N.T." | b"FLT4" => 4,
        b"CD81" | b"OKTA" | b"OCTA" => 8,
        [n, b'C', b'H', b'N'] => digit(*n)?,
        [tens, ones, b'C', b'H' | b'N'] => digit(*tens)? * 10 + digit(*ones)?,
        [b'T', b'D', b'Z', n] => digit(*n)?,
        _ => return None,
    };
    (1..=32).contains(&count).then_some(count)
}

/// Whether the file is tracker music that can be played.
pub fn is_module(bytes: &[u8]) -> bool {
    bytes.starts_with(b"Extended Module: ") || mod_channels(bytes).is_some()
}

impl Sample {
    fn new(mut data: Vec<f32>, loop_start: usize, loop_len: usize, back_and_forth: bool) -> Self {
        let start = loop_start.min(data.len());
        let len = loop_len.min(data.len() - start);
        let mut loop_len = 0;
        if len > 0 {
            data.truncate(start + len);
            if back_and_forth {
                data.extend_from_within(start..);
                data[start + len..].reverse();
            }
            loop_len = data.len() - start;
        }
        let end = data.len();
        let after = if loop_len > 0 { data.get(start) } else { data.last() };
        data.push(after.copied().unwrap_or(0.0));
        Self { data, end, loop_len, pan: 128, ..Self::default() }
    }
}

impl Module {
    /// Loads a file; `None` if it's broken or of another kind.
    pub fn new(bytes: &[u8]) -> Option<Arc<Self>> {
        let mut module = if bytes.starts_with(b"Extended Module: ") { Self::xm(bytes) } else { Self::amiga(bytes) }?;
        if module.orders.is_empty() {
            return None
        }
        module.volumes = (0..module.pan.len()).map(|_| AtomicU32::new(1f32.to_bits())).collect();
        let module = Arc::new(module);
        let (total_frames, loop_start) = Player::new(module.clone()).measure();
        // No one else has it yet
        Arc::try_unwrap(module).ok().map(|module| Arc::new(Self { total_frames, loop_start, ..module }))
    }

    pub fn channels(&self) -> usize {
        self.pan.len()
    }

    /// A channel's volume, as set by the game.
    pub fn volume(&self, channel: usize) -> Option<f32> {
        self.volumes.get(channel).map(|v| f32::from_bits(v.load(Ordering::Relaxed)))
    }

    pub fn set_volume(&self, channel: usize, volume: f32) -> bool {
        self.volumes.get(channel).map(|v| v.store(volume.to_bits(), Ordering::Relaxed)).is_some()
    }

    fn amiga(bytes: &[u8]) -> Option<Self> {
        let channels = mod_channels(bytes)?;
        let length = usize::from(byte(bytes, 950)?).clamp(1, 128);
        let restart = usize::from(byte(bytes, 951)?);
        let table = bytes.get(952..1080)?;
        let count = usize::from(table.iter().copied().filter(|&p| p < 128).max()?) + 1;
        let mut pos = 1084;
        let mut wide = false;
        let mut patterns = Vec::with_capacity(count);
        for _ in 0..count {
            let mut cells = Vec::with_capacity(64 * channels);
            for _ in 0..64 * channels {
                let raw = bytes.get(pos..pos + 4).map_or([0; 4], |b| [b[0], b[1], b[2], b[3]]);
                pos += 4;
                let period = f64::from(u16::from_be_bytes([raw[0] & 15, raw[1]])) * 4.0;
                let mut note = 0;
                if period > 0.0 {
                    note = (49.0 - 12.0 * (period / C4_PERIOD).log2()).round().clamp(1.0, f64::from(NOTES)) as u8;
                    wide |= !(37..=72).contains(&note);
                }
                let (effect, param) = (raw[2] & 15, raw[3]);
                cells.push(Cell { note, instrument: raw[0] & 0xF0 | raw[2] >> 4, volume: 0, effect, param });
            }
            patterns.push(Pattern { rows: 64, cells });
        }
        let mut instruments = Vec::with_capacity(31);
        for header in bytes[20..950].chunks_exact(30) {
            let len = word_be(header, 22)? * 2;
            let (mut start, loop_len) = (word_be(header, 26)? * 2, word_be(header, 28)? * 2);
            // Some old files give the start of the loop in bytes instead of words
            if start + loop_len > len && start / 2 + loop_len <= len {
                start /= 2;
            }
            let data = &bytes[pos.min(bytes.len())..(pos + len).min(bytes.len())];
            pos += len;
            let data = data.iter().map(|&b| f32::from(b as i8) / 128.0).collect();
            let mut sample = Sample::new(data, start, if loop_len > 2 { loop_len } else { 0 }, false);
            sample.volume = i32::from(header[25].min(64));
            sample.finetune = i32::from((header[24] << 4) as i8);
            instruments.push(Instrument { samples: vec![sample], map: vec![0; NOTES.into()], ..Default::default() });
        }
        Some(Self {
            protracker: true,
            linear: false,
            periods: if wide || channels != 4 { (1, 31999) } else { (113 * 4, 856 * 4) },
            // The Amiga plays channels 1 and 4 on the left and 2 and 3 on the right
            pan: (0..channels).map(|i| if i % 4 == 0 || i % 4 == 3 { 48 } else { 208 }).collect(),
            orders: table[..length].to_vec(),
            restart,
            patterns,
            instruments,
            speed: 6,
            tempo: 125,
            volumes: Vec::new(),
            total_frames: 0,
            loop_start: 0,
        })
    }

    fn xm(bytes: &[u8]) -> Option<Self> {
        // Older versions, from betas of FastTracker 2, have their parts in another order
        if word(bytes, 58)? != 0x104 {
            return None
        }
        let header = |i: usize| word(bytes, 64 + i * 2);
        let (length, restart, channels, count) = (header(0)?, header(1)?, header(2)?, header(3)?);
        let (instrument_count, flags, speed, tempo) = (header(4)?, header(5)?, header(6)?, header(7)?);
        if !(1..=128).contains(&channels) {
            return None
        }
        let orders = bytes.get(80..80 + length.min(256))?.to_vec();
        let mut pos = 60usize.checked_add(dword(bytes, 60)?)?;
        let mut patterns = Vec::with_capacity(count.min(256));
        for _ in 0..count.min(256) {
            let rows = word(bytes, pos + 5)?.clamp(1, 256);
            let packed = word(bytes, pos + 7)?;
            pos = pos.checked_add(dword(bytes, pos)?)?;
            let mut input = bytes.get(pos..(pos + packed).min(bytes.len()))?.iter().copied();
            pos += packed;
            let mut cells = vec![Cell::default(); rows * channels];
            for cell in &mut cells {
                let Some(first) = input.next() else { break };
                // Either all five values, or a byte that tells which of them follow
                let mut next = |bit: u8| if first & 0x80 == 0 || first & bit != 0 { input.next().unwrap_or(0) } else { 0 };
                cell.note = if first & 0x80 == 0 { first } else { next(1) };
                cell.instrument = next(2);
                cell.volume = next(4);
                cell.effect = next(8);
                cell.param = next(16);
                if cell.note > KEY_OFF {
                    cell.note = 0;
                }
            }
            patterns.push(Pattern { rows, cells });
        }
        let mut instruments = Vec::with_capacity(instrument_count.min(256));
        for _ in 0..instrument_count.min(256) {
            // Files are sometimes cut off after the last instrument in use
            let Some(instrument) = Self::xm_instrument(bytes, &mut pos) else { break };
            instruments.push(instrument);
        }
        Some(Self {
            protracker: false,
            linear: flags & 1 != 0,
            periods: (1, 31999),
            pan: vec![128; channels],
            orders,
            restart,
            patterns,
            instruments,
            speed: (speed as u32).clamp(1, 31),
            tempo: (tempo as u32).clamp(32, 255),
            volumes: Vec::new(),
            total_frames: 0,
            loop_start: 0,
        })
    }

    fn xm_instrument(bytes: &[u8], pos: &mut usize) -> Option<Instrument> {
        let start = *pos;
        let size = dword(bytes, start)?;
        let count = word(bytes, start + 27)?;
        *pos = start.checked_add(size)?;
        if count == 0 {
            return Some(Instrument::default())
        }
        let sample_header = dword(bytes, start + 29)?.max(18);
        let map = bytes.get(start + 33..start + 129)?.to_vec();
        // Up to 12 points each, then their counts and the settings
        let settings = bytes.get(start + 225..start + 241)?;
        let envelope = |points: usize, count: u8, first: usize, kind: u8| {
            let points: Vec<_> = (0..usize::from(count).min(12))
                .filter_map(|i| {
                    Some((word(bytes, points + i * 4)? as i32, (word(bytes, points + i * 4 + 2)? as i32).clamp(0, 64)))
                })
                .collect();
            let at = |i: usize| usize::from(settings[first + i]);
            Envelope {
                on: kind & 1 != 0 && !points.is_empty(),
                sustain: (kind & 2 != 0).then(|| at(0)),
                looped: (kind & 4 != 0 && at(1) <= at(2) && at(2) < points.len()).then(|| (at(1), at(2))),
                points,
            }
        };
        let volumes = envelope(start + 129, settings[0], 2, settings[8]);
        let pans = envelope(start + 177, settings[1], 5, settings[9]);
        let vibrato = AutoVibrato {
            kind: settings[10],
            sweep: settings[11].into(),
            depth: settings[12].into(),
            rate: settings[13],
        };
        let mut data = (*pos).checked_add(sample_header.checked_mul(count)?)?;
        let mut samples = Vec::with_capacity(count.min(16));
        for i in 0..count.min(256) {
            let header = bytes.get(*pos + i * sample_header..)?.get(..18)?;
            let len = dword(header, 0)?;
            let wide = header[14] & 16 != 0;
            let raw = &bytes[data.min(bytes.len())..data.saturating_add(len).min(bytes.len())];
            data = data.saturating_add(len);
            // Each value is the difference from the one before
            let frames = if wide {
                let mut value = 0i16;
                raw.chunks_exact(2)
                    .map(|b| {
                        value = value.wrapping_add(i16::from_le_bytes([b[0], b[1]]));
                        f32::from(value) / 32768.0
                    })
                    .collect()
            } else {
                let mut value = 0i8;
                raw.iter()
                    .map(|&b| {
                        value = value.wrapping_add(b as i8);
                        f32::from(value) / 128.0
                    })
                    .collect()
            };
            let unit = if wide { 2 } else { 1 };
            let kind = header[14] & 3;
            let loop_len = if kind == 0 { 0 } else { dword(header, 8)? / unit };
            let mut sample = Sample::new(frames, dword(header, 4)? / unit, loop_len, kind & 2 != 0);
            sample.volume = i32::from(header[12].min(64));
            sample.finetune = i32::from(header[13] as i8);
            sample.pan = header[15].into();
            sample.relative = i32::from(header[16] as i8);
            samples.push(sample);
        }
        *pos = data;
        let fade = word(settings, 14)? as i32;
        Some(Instrument { samples, map, volumes, pans, fade, vibrato })
    }

    /// The period of a key (0 is C-0) with a finetune in 128ths of a semitone
    fn period(&self, key: i32, finetune: i32) -> i32 {
        if self.linear {
            // 64 steps per semitone
            7680 - key * 64 - finetune / 2
        } else if let (true, Some(&period)) = (self.protracker, usize::try_from(key - 36).ok().and_then(|i| AMIGA.get(i))) {
            (f64::from(period) * (-f64::from(finetune) / 128.0 / 12.0).exp2()).round() as i32 * 4
        } else {
            let semitones = f64::from(48 - key) - f64::from(finetune) / 128.0;
            (C4_PERIOD * (semitones / 12.0).exp2()).round() as i32
        }
    }

    /// Moves a period up by some semitones
    fn raise(&self, period: i32, semitones: u8) -> i32 {
        if self.linear {
            period - i32::from(semitones) * 64
        } else if self.protracker && self.periods.0 > 1 {
            // Goes through the table from the note that's nearest, and past its end into the next finetune's, which
            // comes after a zero
            let note = AMIGA.iter().position(|&p| period / 4 >= p).unwrap_or(AMIGA.len() - 1) + usize::from(semitones);
            let base = AMIGA.get(note).or_else(|| AMIGA.get(note.checked_sub(AMIGA.len() + 1)?));
            let tuned = |base: i32| f64::from(base) * f64::from(period) / f64::from(AMIGA[note - usize::from(semitones)]);
            base.map_or(period, |&base| if semitones == 0 { period } else { tuned(base).round() as i32 })
        } else {
            (f64::from(period) * (-f64::from(semitones) / 12.0).exp2()).round() as i32
        }
    }

    /// The nearest period that's a whole number of semitones away from C-4, for glissandos
    fn nearest_semitone(&self, period: i32, finetune: i32) -> i32 {
        let base = f64::from(self.period(48, finetune));
        let keys = if self.linear {
            (base - f64::from(period)) / 64.0
        } else {
            (base / f64::from(period.max(1))).log2() * 12.0
        };
        self.period(48 + keys.round() as i32, finetune)
    }

    fn frequency(&self, period: i32) -> f64 {
        if self.linear {
            C4_RATE * (f64::from(4608 - period) / 768.0).exp2()
        } else {
            C4_RATE * C4_PERIOD / f64::from(period.max(1))
        }
    }
}

/// A sample being played
#[derive(Clone, Default)]
struct Voice {
    /// Instrument and sample
    playing: Option<(usize, usize)>,
    position: f64,
    step: f64,
    gains: [f32; 2],
    target: [f32; 2],
    change: [f32; 2],
    /// Frames until the gains reach the target
    ramp: u32,
}

impl Voice {
    fn aim(&mut self, target: [f32; 2]) {
        if target != self.target {
            self.target = target;
            self.ramp = RAMP;
            for ((change, gain), target) in self.change.iter_mut().zip(self.gains).zip(target) {
                *change = (target - gain) / RAMP as f32;
            }
        }
    }

    /// Goes back to the start of the loop, or ends, after the end of the sample
    fn wrap(&mut self, sample: &Sample) {
        if self.position >= sample.end as f64 {
            if sample.loop_len == 0 {
                self.playing = None;
            } else {
                let start = (sample.end - sample.loop_len) as f64;
                self.position = start + (self.position - start) % sample.loop_len as f64;
            }
        }
    }

    /// Moves on without being heard
    fn skip(&mut self, sample: &Sample, frames: usize) {
        self.gains = self.target;
        self.ramp = 0;
        self.position += self.step * frames as f64;
        self.wrap(sample);
    }

    fn mix(&mut self, sample: &Sample, out: &mut [f32]) {
        for frame in out.chunks_exact_mut(2) {
            let index = (self.position as usize).min(sample.end - 1);
            let (from, to) = (sample.data[index], sample.data[index + 1]);
            let value = from + (to - from) * (self.position - index as f64) as f32;
            if self.ramp > 0 {
                self.ramp -= 1;
                if self.ramp == 0 {
                    self.gains = self.target;
                } else {
                    self.gains[0] += self.change[0];
                    self.gains[1] += self.change[1];
                }
            }
            frame[0] += value * self.gains[0];
            frame[1] += value * self.gains[1];
            self.position += self.step;
            if self.position >= sample.end as f64 {
                self.wrap(sample);
                if self.playing.is_none() {
                    break
                }
            }
        }
    }
}

/// Where a note is in an envelope
#[derive(Clone, Default)]
struct Place {
    tick: i32,
    /// The point that was reached last
    point: usize,
    /// In 256ths
    value: i32,
    change: i32,
}

impl Place {
    /// Moves on by a tick and returns the envelope's value in 256ths
    fn step(&mut self, envelope: &Envelope, held: bool) -> i32 {
        let points = &envelope.points;
        self.tick += 1;
        if points.get(self.point).is_some_and(|p| p.0 == self.tick) {
            self.value = points[self.point].1 << 8;
            if let Some((start, end)) = envelope.looped {
                // A note that was let go leaves a loop that ends at the point it's held at
                if self.point == end && (held || envelope.sustain != Some(end)) {
                    self.point = start;
                    self.tick = points[start].0;
                    self.value = points[start].1 << 8;
                }
            }
            self.change = 0;
            if !(held && envelope.sustain == Some(self.point)) {
                if let Some(next) = points.get(self.point + 1) {
                    let from = points[self.point];
                    if next.0 > from.0 {
                        self.change = ((next.1 - from.1) << 8) / (next.0 - from.0);
                    }
                    self.point += 1;
                }
            } else {
                // Comes back to this point every tick until the note is let go
                self.tick -= 1;
            }
            return self.value
        }
        self.value = (self.value + self.change).clamp(0, 64 << 8);
        self.value
    }
}

/// What the whole song shares
struct Song {
    speed: u32,
    tempo: u32,
    /// 0 to 64
    volume: i32,
    /// The order and row to go on with after this row, if it isn't the next one
    jump: Option<usize>,
    break_row: Option<usize>,
    loop_row: Option<usize>,
    /// How many times this row is played again
    delay: u32,
    row: usize,
}

#[derive(Clone, Default)]
struct Channel {
    cell: Cell,
    /// The instrument that notes use (from 1), and the one being played
    instrument: usize,
    active: Option<(usize, usize)>,
    note: u8,
    relative: i32,
    finetune: i32,
    /// The note's period, and the one that arpeggios and vibratos make of it for now
    period: i32,
    shown_period: i32,
    /// The same for the volume (0 to 64)
    volume: i32,
    shown_volume: i32,
    pan: i32,
    default_volume: i32,
    default_pan: i32,
    /// The note was let go; `fade` goes down from 32768 then
    released: bool,
    fade: i32,
    volumes: Place,
    pans: Place,
    auto_position: u8,
    auto_depth: i32,
    auto_sweep: i32,
    // What effects remember
    up: u8,
    down: u8,
    fine_up: u8,
    fine_down: u8,
    extra_up: u8,
    extra_down: u8,
    slide_speed: i32,
    slide_target: i32,
    /// Whether the period goes up to the target (1) or down (-1), or there's none (0)
    slide_way: i32,
    glissando: bool,
    vibrato_speed: u8,
    vibrato_depth: i32,
    vibrato_position: u8,
    vibrato_wave: u8,
    tremolo_speed: u8,
    tremolo_depth: i32,
    tremolo_position: u8,
    tremolo_wave: u8,
    volume_slide: u8,
    volume_up: u8,
    volume_down: u8,
    song_slide: u8,
    pan_slide: u8,
    offset: u8,
    retrig: u8,
    retrig_volume: u8,
    retrig_count: u8,
    tremor: u8,
    tremor_count: u8,
    tremor_on: bool,
    loop_row: usize,
    loop_count: u8,
    // What's heard
    /// A sample to start with this tick, from this frame on
    start: Option<usize>,
    voice: Voice,
    /// What played before, being turned down
    fading: Option<Voice>,
}

fn memory(kept: &mut u8, param: u8) -> i32 {
    if param != 0 {
        *kept = param;
    }
    i32::from(*kept)
}

/// The same for slides, which ProTracker doesn't remember
fn slide_memory(module: &Module, kept: &mut u8, param: u8) -> i32 {
    if module.protracker { param.into() } else { memory(kept, param) }
}

/// The height of a vibrato's or tremolo's wave (-255 to 255)
fn wave(kind: u8, position: u8, falling: bool) -> i32 {
    const SINE: [u8; 32] = [
        0, 24, 49, 74, 97, 120, 141, 161, 180, 197, 212, 224, 235, 244, 250, 253, 255, 253, 250, 244, 235, 224, 212, 197,
        180, 161, 141, 120, 97, 74, 49, 24,
    ];
    let step = position >> 2 & 31;
    let height = match kind & 3 {
        0 => SINE[usize::from(step)],
        1 if falling => !(step << 3),
        1 => step << 3,
        _ => 255,
    };
    if position < 128 { i32::from(height) } else { -i32::from(height) }
}

impl Channel {
    fn instrument<'a>(&self, module: &'a Module) -> Option<&'a Instrument> {
        module.instruments.get(self.active?.0)
    }

    fn set_volume(&mut self, volume: i32) {
        self.volume = volume.clamp(0, 64);
        self.shown_volume = self.volume;
    }

    fn set_period(&mut self, module: &Module, period: i32) {
        self.period = period.clamp(module.periods.0, module.periods.1);
        self.shown_period = self.period;
    }

    fn let_go(&mut self, module: &Module) {
        self.released = true;
        let Some(instrument) = self.instrument(module) else { return };
        // The envelopes go on from the point the note was held at
        for (place, envelope) in [(&mut self.volumes, &instrument.volumes), (&mut self.pans, &instrument.pans)] {
            if let Some(point) = envelope.points.get(place.point) {
                if envelope.on && place.tick >= point.0 {
                    place.tick = point.0 - 1;
                }
            }
        }
        if !instrument.volumes.on {
            self.set_volume(0);
        }
    }

    /// Goes back to the sample's own volume and place, as a cell with an instrument does
    fn reset_volume(&mut self, module: &Module) {
        self.set_volume(self.default_volume);
        if !module.protracker {
            self.pan = self.default_pan;
        }
    }

    fn restart_envelopes(&mut self, module: &Module) {
        if self.vibrato_wave & 4 == 0 {
            self.vibrato_position = 0;
        }
        if self.tremolo_wave & 4 == 0 {
            self.tremolo_position = 0;
        }
        self.retrig_count = 0;
        self.tremor_count = 0;
        self.tremor_on = false;
        self.released = false;
        self.fade = 32768;
        self.volumes = Place { tick: -1, ..Place::default() };
        self.pans = self.volumes.clone();
        let Some(instrument) = self.instrument(module) else { return };
        let vibrato = &instrument.vibrato;
        self.auto_position = 0;
        self.auto_sweep = if vibrato.sweep > 0 { (vibrato.depth << 8) / vibrato.sweep } else { 0 };
        self.auto_depth = if vibrato.sweep > 0 { 0 } else { vibrato.depth << 8 };
    }

    /// Starts a note (0: the last one again)
    fn trigger(&mut self, module: &Module, note: u8, effect: u8, param: u8) {
        if note == KEY_OFF {
            return self.let_go(module)
        }
        if note != 0 {
            self.note = note;
        }
        if self.note == 0 {
            return
        }
        let index = self.instrument.wrapping_sub(1);
        let key = usize::from(self.note - 1);
        self.active = module.instruments.get(index).and_then(|instrument| {
            let sample = usize::from(*instrument.map.get(key)?);
            instrument.samples.get(sample).map(|_| (index, sample))
        });
        // An instrument without a sample is silent
        self.start = Some(0);
        let Some((_, sample)) = self.active else { return };
        let sample = &module.instruments[index].samples[sample];
        self.relative = sample.relative;
        let key = key as i32 + self.relative;
        if !(0..=118).contains(&key) {
            self.start = None;
            return
        }
        self.default_volume = sample.volume;
        self.default_pan = sample.pan;
        self.finetune = match (effect, param >> 4) {
            (0xE, 5) if module.protracker => i32::from((param << 4) as i8),
            (0xE, 5) => i32::from(param << 4) - 128,
            _ => sample.finetune,
        };
        self.period = module.period(key, self.finetune);
        self.shown_period = self.period;
        if effect == 9 {
            self.start = Some(memory(&mut self.offset, param) as usize * 256);
        }
    }

    /// Plays a row of the score: the first tick
    fn start_row(&mut self, module: &Module, cell: Cell, song: &mut Song) {
        // An arpeggio or vibrato that ended leaves the note's own pitch behind
        let vibrato = |cell: Cell| matches!(cell.effect, 4 | 6);
        if (self.cell.effect == 0 && self.cell.param != 0) || (vibrato(self.cell) && !vibrato(cell)) {
            self.shown_period = self.period;
        }
        self.cell = cell;
        if cell.instrument != 0 {
            self.instrument = cell.instrument.into();
        }
        // Delayed notes start in a later tick
        if cell.effect == 0xE && cell.param > 0xD0 && cell.param <= 0xDF {
            return
        }
        let slide = cell.volume >> 4 == 0xF || matches!(cell.effect, 3 | 5);
        if slide {
            // Slides to the note instead of starting it
            if cell.volume >> 4 == 0xF {
                if cell.volume & 15 != 0 {
                    self.slide_speed = i32::from(cell.volume & 15) * 64;
                }
            } else if cell.effect == 3 && cell.param != 0 {
                self.slide_speed = i32::from(cell.param) * 4;
            }
            match cell.note {
                0 => (),
                KEY_OFF => self.let_go(module),
                note => {
                    let key = i32::from(note) - 1 + self.relative;
                    if (0..=118).contains(&key) {
                        self.slide_target = module.period(key, self.finetune);
                        self.slide_way = (self.slide_target - self.period).signum();
                    }
                },
            }
        } else if cell.effect == 0x14 && cell.param == 0 {
            self.let_go(module);
        } else if cell.note != 0 || (cell.effect == 0xE && cell.param == 0x90) {
            self.trigger(module, cell.note, cell.effect, cell.param);
        }
        if cell.instrument != 0 {
            if module.protracker {
                // Even without a note, the settings are those of the new sample
                if let Some(sample) = module.instruments.get(self.instrument - 1).and_then(|i| i.samples.first()) {
                    self.default_volume = sample.volume;
                }
            }
            self.reset_volume(module);
            if cell.note != KEY_OFF && (slide || cell.effect != 0x14 || cell.param != 0) {
                self.restart_envelopes(module);
            }
        }
        self.start_effects(module, song);
    }

    /// The effects of a row's first tick
    fn start_effects(&mut self, module: &Module, song: &mut Song) {
        let Cell { volume, effect, param, .. } = self.cell;
        let low = volume & 15;
        match volume {
            0x10..=0x50 => self.set_volume(i32::from(volume - 0x10)),
            0x80..=0x8F => self.set_volume(self.volume - i32::from(low)),
            0x90..=0x9F => self.set_volume(self.volume + i32::from(low)),
            0xA1..=0xAF => self.vibrato_speed = low * 4,
            0xC0..=0xCF => self.pan = i32::from(low) * 16,
            _ => (),
        }
        let (high, low) = (param >> 4, param & 15);
        match effect {
            0x8 => self.pan = param.into(),
            0xB => {
                song.jump = Some(param.into());
                song.break_row = Some(0);
            },
            0xC => self.set_volume(param.into()),
            // The row is written in decimal
            0xD => song.break_row = Some(Some(usize::from(high) * 10 + usize::from(low)).filter(|&r| r < 64).unwrap_or(0)),
            0xE => match high {
                1 => {
                    let amount = slide_memory(module, &mut self.fine_up, low) * 4;
                    self.set_period(module, self.period - amount);
                },
                2 => {
                    let amount = slide_memory(module, &mut self.fine_down, low) * 4;
                    self.set_period(module, self.period + amount);
                },
                3 => self.glissando = low != 0,
                4 => self.vibrato_wave = low,
                6 if low == 0 => self.loop_row = song.row,
                6 => {
                    if self.loop_count == 0 {
                        self.loop_count = low;
                        song.loop_row = Some(self.loop_row);
                    } else {
                        self.loop_count -= 1;
                        if self.loop_count > 0 {
                            song.loop_row = Some(self.loop_row);
                        }
                    }
                },
                7 => self.tremolo_wave = low,
                8 => self.pan = i32::from(low) * 17,
                0xA => {
                    let amount = slide_memory(module, &mut self.volume_up, low);
                    self.set_volume(self.volume + amount);
                },
                0xB => {
                    let amount = slide_memory(module, &mut self.volume_down, low);
                    self.set_volume(self.volume - amount);
                },
                0xC if low == 0 => self.set_volume(0),
                0xE if song.delay == 0 => song.delay = low.into(),
                _ => (),
            },
            0xF if param >= 32 => song.tempo = param.into(),
            0xF if param > 0 => song.speed = param.into(),
            // G: the song's volume
            0x10 => song.volume = i32::from(param.min(64)),
            // L: moves on to a place in the envelope
            0x15 => {
                if let Some(instrument) = self.instrument(module) {
                    for (place, envelope) in [(&mut self.volumes, &instrument.volumes), (&mut self.pans, &instrument.pans)] {
                        if envelope.on {
                            let tick = i32::from(param);
                            let point = envelope.points.iter().position(|p| p.0 > tick).unwrap_or(envelope.points.len());
                            *place = Place { tick: tick - 1, point, ..Place::default() };
                            if point > 0 {
                                let (from, to) = (envelope.points[point - 1], envelope.points.get(point));
                                place.value = from.1 << 8;
                                if let Some(to) = to {
                                    place.change = ((to.1 - from.1) << 8) / (to.0 - from.0).max(1);
                                    place.value += place.change * (tick - from.0 - 1);
                                }
                            }
                        }
                    }
                }
            },
            // R: starts the note again and again
            0x1B => {
                if low != 0 {
                    self.retrig = low;
                }
                if high != 0 {
                    self.retrig_volume = high;
                }
                if volume == 0 {
                    self.repeat_note(module);
                }
            },
            // X: very small slides
            0x21 => match high {
                1 => {
                    let amount = memory(&mut self.extra_up, low);
                    self.set_period(module, self.period - amount);
                },
                2 => {
                    let amount = memory(&mut self.extra_down, low);
                    self.set_period(module, self.period + amount);
                },
                _ => (),
            },
            _ => (),
        }
    }

    fn repeat_note(&mut self, module: &Module) {
        self.retrig_count += 1;
        if self.retrig_count < self.retrig {
            return
        }
        self.retrig_count = 0;
        let volume = self.volume;
        self.set_volume(match self.retrig_volume {
            n @ 1..=5 => volume - (1 << (n - 1)),
            6 => (volume >> 1) + (volume >> 3) + (volume >> 4),
            7 => volume >> 1,
            n @ 9..=13 => volume + (1 << (n - 9)),
            14 => volume + (volume >> 1),
            15 => volume * 2,
            _ => volume,
        });
        self.set_cell_volume();
        self.trigger(module, 0, 0, 0);
    }

    /// The volume column's volume or place, for notes that start late
    fn set_cell_volume(&mut self) {
        match self.cell.volume {
            volume @ 0x10..=0x50 => self.set_volume(i32::from(volume - 0x10)),
            volume @ 0xC0..=0xCF => self.pan = i32::from(volume & 15) * 16,
            _ => (),
        }
    }

    fn slide_volume(&mut self, module: &Module, param: u8) {
        let param = slide_memory(module, &mut self.volume_slide, param);
        self.set_volume(if param >> 4 != 0 { self.volume + (param >> 4) } else { self.volume - param });
    }

    fn slide_to_note(&mut self, module: &Module) {
        if self.slide_way == 0 {
            return
        }
        self.period += self.slide_speed * self.slide_way;
        if (self.slide_target - self.period).signum() != self.slide_way {
            self.period = self.slide_target;
            // Done in ProTracker. FastTracker 2 stays ready to slide up to the same note again
            self.slide_way = if module.protracker { 0 } else { 1 };
        }
        self.shown_period =
            if self.glissando { module.nearest_semitone(self.period, self.finetune) } else { self.period };
    }

    fn vibrato(&mut self) {
        let height = wave(self.vibrato_wave, self.vibrato_position, self.vibrato_position >= 128);
        self.shown_period = self.period + height.signum() * (height.abs() * self.vibrato_depth >> 5);
        self.vibrato_position = self.vibrato_position.wrapping_add(self.vibrato_speed);
    }

    /// The effects of the later ticks
    fn later_effects(&mut self, module: &Module, song: &mut Song, tick: u32) {
        let Cell { volume, effect, param, note, instrument } = self.cell;
        let low = i32::from(volume & 15);
        match volume >> 4 {
            6 => self.set_volume(self.volume - low),
            7 => self.set_volume(self.volume + low),
            0xB => {
                if low != 0 {
                    self.vibrato_depth = low;
                }
                self.vibrato();
            },
            0xD => self.pan = (self.pan - low).max(0),
            0xE => self.pan = (self.pan + low).min(255),
            0xF => self.slide_to_note(module),
            _ => (),
        }
        let (high, low) = (param >> 4, param & 15);
        match effect {
            0 if param != 0 => {
                // ProTracker goes up through the three notes. FastTracker 2 counts a row's ticks down for this
                let step = if module.protracker {
                    tick % 3
                } else {
                    match song.speed.saturating_sub(tick) {
                        step @ 0..=15 => step % 3,
                        16 => 0,
                        _ => 2,
                    }
                };
                self.shown_period = match step {
                    0 => self.period,
                    1 => module.raise(self.period, high),
                    _ => module.raise(self.period, low),
                };
            },
            1 => {
                let amount = slide_memory(module, &mut self.up, param) * 4;
                self.set_period(module, self.period - amount);
            },
            2 => {
                let amount = slide_memory(module, &mut self.down, param) * 4;
                self.set_period(module, self.period + amount);
            },
            3 => self.slide_to_note(module),
            4 | 6 => {
                if effect == 4 {
                    if high != 0 {
                        self.vibrato_speed = high * 4;
                    }
                    if low != 0 {
                        self.vibrato_depth = low.into();
                    }
                }
                self.vibrato();
                if effect == 6 {
                    self.slide_volume(module, param);
                }
            },
            5 => {
                self.slide_to_note(module);
                self.slide_volume(module, param);
            },
            7 => {
                if high != 0 {
                    self.tremolo_speed = high * 4;
                }
                if low != 0 {
                    self.tremolo_depth = low.into();
                }
                let height = wave(self.tremolo_wave, self.tremolo_position, self.vibrato_position >= 128);
                let change = height.signum() * (height.abs() * self.tremolo_depth >> 6);
                self.shown_volume = (self.volume + change).clamp(0, 64);
                self.tremolo_position = self.tremolo_position.wrapping_add(self.tremolo_speed);
            },
            0xA => self.slide_volume(module, param),
            0xE => match high {
                9 if low != 0 && tick % u32::from(low) == 0 => {
                    self.trigger(module, 0, 0, 0);
                    self.restart_envelopes(module);
                },
                0xC if tick == u32::from(low) => self.set_volume(0),
                0xD if tick == u32::from(low) => {
                    if note == 0 && module.protracker {
                        return
                    }
                    self.trigger(module, note, 0, 0);
                    if instrument != 0 {
                        self.reset_volume(module);
                    }
                    if note != KEY_OFF {
                        self.restart_envelopes(module);
                    }
                    self.set_cell_volume();
                },
                _ => (),
            },
            // H: slides the song's volume
            0x11 => {
                let param = memory(&mut self.song_slide, param);
                let change = if param >> 4 != 0 { param >> 4 } else { -param };
                song.volume = (song.volume + change).clamp(0, 64);
            },
            // K: lets go of the note
            0x14 if tick == u32::from(param & 31) => self.let_go(module),
            // P: slides between left and right
            0x19 => {
                let param = memory(&mut self.pan_slide, param);
                let change = if param >> 4 != 0 { param >> 4 } else { -param };
                self.pan = (self.pan + change).clamp(0, 255);
            },
            0x1B => self.repeat_note(module),
            // T: turns the note on and off
            0x1D => {
                let param = memory(&mut self.tremor, param) as u8;
                if self.tremor_count == 0 {
                    self.tremor_on = !self.tremor_on;
                    self.tremor_count = if self.tremor_on { param >> 4 } else { param & 15 };
                } else {
                    self.tremor_count -= 1;
                }
                self.shown_volume = if self.tremor_on { self.volume } else { 0 };
            },
            _ => (),
        }
    }

    /// Works out this tick's sound: the envelopes, the instrument's own vibrato and the volume
    fn update(&mut self, module: &Module, song: &Song, volume: f32) {
        let mut period = self.shown_period;
        let mut level = f32::from(self.shown_volume as i16) / 64.0;
        let mut pan = self.pan;
        if let (Some(instrument), false) = (self.instrument(module), module.protracker) {
            if self.released {
                self.fade = (self.fade - instrument.fade).max(0);
            }
            level *= self.fade as f32 / 32768.0;
            if instrument.volumes.on {
                level *= self.volumes.step(&instrument.volumes, !self.released) as f32 / f32::from(64u16 << 8);
            }
            if instrument.pans.on {
                let value = self.pans.step(&instrument.pans, !self.released);
                pan += (value - (32 << 8)) * (128 - (pan - 128).abs()) / (32 << 8);
            }
            let vibrato = &instrument.vibrato;
            if vibrato.depth > 0 {
                let mut depth = self.auto_depth;
                if self.auto_sweep > 0 {
                    if self.released {
                        // FastTracker 2 forgets how far it was here
                        depth = self.auto_sweep;
                    } else {
                        depth += self.auto_sweep;
                        if depth >> 8 > vibrato.depth {
                            depth = vibrato.depth << 8;
                            self.auto_sweep = 0;
                        }
                        self.auto_depth = depth;
                    }
                }
                self.auto_position = self.auto_position.wrapping_add(vibrato.rate);
                let place = i32::from(self.auto_position);
                let height = match vibrato.kind {
                    1 => if place > 127 { 64 } else { -64 },
                    2 => ((place >> 1) + 64 & 127) - 64,
                    3 => (64 - (place >> 1) & 127) - 64,
                    _ => (-64.0 * (f64::from(place) / 128.0 * std::f64::consts::PI).sin()).round() as i32,
                };
                period += height * depth >> 14;
            }
        }
        if let Some(offset) = self.start.take() {
            if self.voice.playing.is_some() {
                let mut old = std::mem::take(&mut self.voice);
                old.aim([0.0; 2]);
                self.fading = Some(old);
            }
            self.voice = Voice { playing: self.active, position: offset as f64, ..Voice::default() };
            if let Some((instrument, sample)) = self.active {
                let sample = &module.instruments[instrument].samples[sample];
                if sample.end == 0 || (offset >= sample.end && !module.protracker) {
                    // FastTracker 2 plays nothing when asked to start after the end
                    self.voice.playing = None;
                }
                self.voice.wrap(sample);
            }
        }
        self.voice.step = module.frequency(period) / f64::from(RATE);
        level *= song.volume as f32 / 64.0 * volume * GAIN;
        let right = pan.clamp(0, 256) as f32 / 256.0;
        self.voice.aim([level * (1.0 - right).sqrt(), level * right.sqrt()]);
    }
}

pub struct Player {
    module: Arc<Module>,
    channels: Vec<Channel>,
    song: Song,
    order: usize,
    /// The tick of the row that comes next
    tick: u32,
    /// Frames played, and those left of the current tick
    pub frame: u64,
    left: usize,
    /// Part of a frame that ticks are still owed
    rest: f64,
    /// The rows that a loop inside of a pattern just went back over
    looped: Option<(usize, usize)>,
}

impl Player {
    pub fn new(module: Arc<Module>) -> Self {
        let song = Song {
            speed: module.speed,
            tempo: module.tempo,
            volume: 64,
            jump: None,
            break_row: None,
            loop_row: None,
            delay: 0,
            row: 0,
        };
        let channels = module.pan.iter().map(|&pan| Channel { pan: pan.into(), ..Channel::default() }).collect();
        Self { module, channels, song, order: 0, tick: 0, frame: 0, left: 0, rest: 0.0, looped: None }
    }

    fn pattern(&self) -> Option<&Pattern> {
        self.module.patterns.get(usize::from(*self.module.orders.get(self.order)?))
    }

    /// Plays the next tick of the score and returns how many frames it lasts
    fn next_tick(&mut self) -> usize {
        let module = self.module.clone();
        if self.tick == 0 {
            let pattern = module.orders.get(self.order).and_then(|&p| module.patterns.get(usize::from(p)));
            let cells = pattern.and_then(|p| p.cells.get(self.song.row * module.channels()..)).unwrap_or_default();
            for (i, channel) in self.channels.iter_mut().enumerate() {
                channel.start_row(&module, cells.get(i).copied().unwrap_or_default(), &mut self.song);
            }
        } else {
            let tick = self.tick % self.song.speed;
            for channel in &mut self.channels {
                channel.later_effects(&module, &mut self.song, tick);
            }
        }
        for (i, channel) in self.channels.iter_mut().enumerate() {
            channel.update(&module, &self.song, module.volume(i).unwrap_or(1.0));
        }
        self.rest += f64::from(RATE) * 2.5 / f64::from(self.song.tempo);
        let frames = self.rest as usize;
        self.rest -= frames as f64;
        self.tick += 1;
        if self.tick >= self.song.speed * (self.song.delay + 1) {
            self.next_row();
        }
        frames
    }

    fn next_row(&mut self) {
        self.tick = 0;
        self.song.delay = 0;
        let (jump, break_row) = (self.song.jump.take(), self.song.break_row.take());
        if let Some(row) = self.song.loop_row.take() {
            self.looped = Some((row, self.song.row));
            self.song.row = row;
            return
        }
        if jump.is_some() || break_row.is_some() {
            self.order = jump.unwrap_or(self.order + 1);
            self.song.row = break_row.unwrap_or(0);
        } else {
            self.song.row += 1;
            if self.song.row < self.pattern().map_or(64, |p| p.rows) {
                return
            }
            self.order += 1;
            self.song.row = 0;
        }
        if self.order >= self.module.orders.len() {
            self.order = if self.module.restart < self.module.orders.len() { self.module.restart } else { 0 };
        }
        if self.song.row >= self.pattern().map_or(64, |p| p.rows) {
            self.song.row = 0;
        }
    }

    /// How long the song is, and the frame it goes back to at its end: when it comes to a row it already played
    fn measure(mut self) -> (u64, u64) {
        let mut seen = HashMap::new();
        while self.frame < MAX_FRAMES {
            if self.tick == 0 {
                if let Some((from, to)) = self.looped.take() {
                    for row in from..=to {
                        seen.remove(&(self.order, row));
                    }
                }
                if let Some(frame) = seen.insert((self.order, self.song.row), self.frame) {
                    return (self.frame, frame)
                }
            }
            self.frame += self.next_tick() as u64;
        }
        (self.frame, 0)
    }

    fn voices(&mut self, mut f: impl FnMut(&mut Voice, &Sample)) {
        for channel in &mut self.channels {
            for voice in channel.fading.iter_mut().chain([&mut channel.voice]) {
                if let Some((instrument, sample)) = voice.playing {
                    f(voice, &self.module.instruments[instrument].samples[sample]);
                }
            }
            if channel.fading.as_ref().is_some_and(|v| v.ramp == 0 || v.playing.is_none()) {
                channel.fading = None;
            }
        }
    }

    /// Appends the next frames (left and right) to `out` and returns `true`, or returns `false` at the end of the song.
    pub fn read(&mut self, out: &mut Vec<f32>) -> bool {
        if self.frame >= self.module.total_frames {
            return false
        }
        if self.left == 0 {
            self.left = self.next_tick();
        }
        let start = out.len();
        out.resize(start + self.left * 2, 0.0);
        self.voices(|voice, sample| voice.mix(sample, &mut out[start..]));
        self.frame += self.left as u64;
        self.left = 0;
        true
    }

    /// Makes the next `read` start at another frame.
    pub fn seek(&mut self, frame: u64) {
        let total = self.module.total_frames;
        if self.frame >= total && self.left == 0 && frame == self.module.loop_start {
            // The score goes on from there by itself, with notes still sounding
            self.frame = frame;
            return
        }
        if frame < self.frame {
            *self = Self::new(self.module.clone());
        }
        while self.frame < frame.min(total) {
            if self.left == 0 {
                self.left = self.next_tick();
            }
            let frames = self.left.min((frame.min(total) - self.frame) as usize);
            self.voices(|voice, sample| voice.skip(sample, frames));
            self.frame += frames as u64;
            self.left -= frames;
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A square wave of 32 frames
    fn square() -> Vec<u8> {
        (0..32).map(|i| if i < 16 { 64 } else { -64i8 as u8 }).collect()
    }

    /// A MOD file with 4 channels and one looped sample at volume 64. A cell is given by its pattern, row, channel and
    /// four bytes
    pub fn amiga(orders: &[u8], restart: u8, cells: &[(usize, usize, usize, [u8; 4])]) -> Vec<u8> {
        let mut file = vec![0; 1084];
        file[42..44].copy_from_slice(&16u16.to_be_bytes());
        file[45] = 64;
        file[48..50].copy_from_slice(&16u16.to_be_bytes());
        file[950] = orders.len() as u8;
        file[951] = restart;
        file[952..952 + orders.len()].copy_from_slice(orders);
        file[1080..1084].copy_from_slice(b"M.K.");
        let patterns = usize::from(*orders.iter().max().unwrap()) + 1;
        file.resize(1084 + patterns * 1024, 0);
        for &(pattern, row, channel, cell) in cells {
            let pos = 1084 + pattern * 1024 + row * 16 + channel * 4;
            file[pos..pos + 4].copy_from_slice(&cell);
        }
        file.extend(square());
        file
    }

    /// An XM file with 2 channels, one pattern and one instrument with a looped sample. A cell is given by its row,
    /// channel and five values
    fn xm(rows: u16, flags: u16, envelope: &[(u16, u16)], sustain: u8, fade: u16, cells: &[(usize, usize, [u8; 5])]) -> Vec<u8> {
        let mut file = b"Extended Module: test                 \x1AFastTracker v2.00   ".to_vec();
        file.truncate(58);
        file.resize(58, 0);
        file.extend(0x104u16.to_le_bytes());
        file.extend(276u32.to_le_bytes());
        for value in [1, 0, 2, 1, 1, flags, 6, 125u16] {
            file.extend(value.to_le_bytes());
        }
        file.resize(60 + 276, 0);
        let mut packed = Vec::new();
        for row in 0..usize::from(rows) {
            for channel in 0..2 {
                match cells.iter().find(|c| c.0 == row && c.1 == channel) {
                    Some((_, _, cell)) if cell[0] != 0 => packed.extend(cell),
                    Some((_, _, cell)) => {
                        packed.push(0x9E);
                        packed.extend(&cell[1..]);
                    },
                    None => packed.push(0x80),
                }
            }
        }
        file.extend(9u32.to_le_bytes());
        file.push(0);
        file.extend(rows.to_le_bytes());
        file.extend((packed.len() as u16).to_le_bytes());
        file.extend(packed);
        let mut instrument = vec![0; 263];
        instrument[0..4].copy_from_slice(&263u32.to_le_bytes());
        instrument[27] = 1;
        instrument[29] = 40;
        for (i, (tick, value)) in envelope.iter().enumerate() {
            instrument[129 + i * 4..131 + i * 4].copy_from_slice(&tick.to_le_bytes());
            instrument[131 + i * 4..133 + i * 4].copy_from_slice(&value.to_le_bytes());
        }
        instrument[225] = envelope.len() as u8;
        instrument[227] = sustain;
        instrument[233] = if envelope.is_empty() { 0 } else { 3 };
        instrument[239..241].copy_from_slice(&fade.to_le_bytes());
        file.extend(instrument);
        let mut sample = vec![0; 40];
        sample[0] = 32;
        sample[8] = 32;
        sample[12] = 64;
        sample[14] = 1;
        sample[15] = 128;
        file.extend(sample);
        let mut before = 0u8;
        file.extend(square().into_iter().map(|value| {
            let change = value.wrapping_sub(before);
            before = value;
            change
        }));
        file
    }

    fn play(file: &[u8], frames: usize) -> Vec<f32> {
        let mut player = Player::new(Module::new(file).unwrap());
        let mut out = Vec::new();
        while out.len() < frames * 2 && player.read(&mut out) {}
        out.truncate(frames * 2);
        out
    }

    /// The loudness of a part of one side, given in ticks of 960 frames
    fn loudness(out: &[f32], side: usize, ticks: std::ops::Range<usize>) -> f32 {
        let part = out[ticks.start * 1920..ticks.end * 1920].chunks_exact(2).map(|f| f[side]);
        // A new volume takes a moment to be reached
        let part: Vec<f32> = part.skip(100).collect();
        (part.iter().map(|s| s * s).sum::<f32>() / part.len() as f32).sqrt()
    }

    /// Waves per second, over some ticks of 960 frames
    fn pitch(out: &[f32], ticks: std::ops::Range<usize>) -> f64 {
        let part = out[ticks.start * 1920..ticks.end * 1920].chunks_exact(2).map(|f| f[0] + f[1]);
        // What played before takes a moment to disappear
        let part: Vec<f32> = part.skip(100).collect();
        let rises: Vec<usize> = (1..part.len()).filter(|&i| part[i - 1] < 0.0 && part[i] >= 0.0).collect();
        let waves = rises.len() - 1;
        waves as f64 * 48000.0 / (rises[waves] - rises[0]) as f64
    }

    const C4: [u8; 4] = [1, 0xAC, 0x10, 0];

    #[test]
    fn songs_end_where_they_repeat() {
        // 64 rows of 6 ticks of 960 frames
        const ROW: u64 = 6 * 960;
        let length = |file: &[u8]| {
            let module = Module::new(file).unwrap();
            (module.total_frames / ROW, module.loop_start / ROW)
        };
        assert_eq!(length(&amiga(&[0], 127, &[])), (64, 0));
        assert_eq!(length(&amiga(&[0, 1, 0], 1, &[])), (192, 64));
        // D: on to row 10 of the next pattern (written in decimal)
        assert_eq!(length(&amiga(&[0, 1], 0, &[(0, 3, 2, [0, 0, 0xD, 0x10])])), (4 + 54, 0));
        // B: back to the second one, for good
        assert_eq!(length(&amiga(&[0, 1, 2], 0, &[(2, 7, 0, [0, 0, 0xB, 1])])), (64 + 64 + 8, 64));
        // E6: rows 2 to 4 three times
        let twice = [(0, 2, 0, [0, 0, 0xE, 0x60]), (0, 4, 0, [0, 0, 0xE, 0x62])];
        assert_eq!(length(&amiga(&[0], 0, &twice)), (64 + 6, 0));
        // EE: a row lasts three times as long; F: two ticks per row, at twice the tempo
        assert_eq!(length(&amiga(&[0], 0, &[(0, 9, 1, [0, 0, 0xE, 0xE2])])), (66, 0));
        assert_eq!(length(&amiga(&[0], 0, &[(0, 0, 1, [0, 0, 0xF, 2]), (0, 0, 2, [0, 0, 0xF, 250])])), (64 / 6, 0));
        assert_eq!(length(&xm(32, 1, &[], 0, 0, &[(9, 1, [0, 0, 0, 0xD, 0])])), (10, 0));
    }

    #[test]
    fn notes_have_their_pitch() {
        // The sample's 32 frames are one wave
        let c4 = 8363.0 / 32.0;
        let near = |a: f64, b: f64| assert!((a / b - 1.0).abs() < 0.004, "{a} instead of {b}");
        let notes = [
            (0, 0, 0, C4),
            (0, 1, 0, [0, 0xD6, 0x10, 0]),
            // Up by 4 semitones each tick after the first, then all three notes in turn
            (0, 2, 0, [1, 0xAC, 0x11, 0]),
            (0, 3, 0, [1, 0xAC, 0x10, 0x47]),
            // Slides to the octave above and stays there
            (0, 4, 0, [1, 0xAC, 0x10, 0]),
            (0, 5, 0, [0, 0xD6, 0x03, 0x60]),
        ];
        let out = play(&amiga(&[0], 0, &notes), 960 * 64);
        near(pitch(&out, 0..6), c4);
        near(pitch(&out, 6..12), c4 * 2.0);
        near(pitch(&out, 18..19), c4);
        near(pitch(&out, 19..20), c4 * 428.0 / 340.0);
        near(pitch(&out, 20..21), c4 * 428.0 / 286.0);
        near(pitch(&out, 21..22), c4);
        near(pitch(&out, 30..31), c4);
        near(pitch(&out, 31..32), c4 * 428.0 / 332.0);
        near(pitch(&out, 34..36), c4 * 2.0);
        for flags in [0, 1] {
            let cells = [(0, 0, [49, 1, 0, 0, 0]), (1, 0, [61, 1, 0, 0, 0]), (2, 0, [49, 1, 0, 0, 0]), (3, 0, [61, 0, 0, 3, 255])];
            let out = play(&xm(8, flags, &[], 0, 0, &cells), 960 * 40);
            near(pitch(&out, 0..6), c4);
            near(pitch(&out, 6..12), c4 * 2.0);
            near(pitch(&out, 12..18), c4);
            near(pitch(&out, 20..30), c4 * 2.0);
        }
    }

    #[test]
    fn volumes() {
        let half = [(0, 0, 0, C4), (0, 1, 0, [0, 0, 0xC, 32]), (0, 2, 0, [0, 0, 0xA, 4]), (0, 3, 0, [0, 0, 0xE, 0xC3])];
        let out = play(&amiga(&[0], 0, &half), 960 * 30);
        let full = loudness(&out, 0, 0..6);
        assert!(full > 0.05);
        // The first channel is on the left
        assert!(loudness(&out, 1, 0..6) < full * 0.6);
        assert!((loudness(&out, 0, 6..12) / full - 0.5).abs() < 0.01);
        assert!((loudness(&out, 0, 14..15) / full - 24.0 / 64.0).abs() < 0.01);
        assert!((loudness(&out, 0, 18..21) / full - 12.0 / 64.0).abs() < 0.01);
        assert_eq!(loudness(&out, 0, 21..24), 0.0);
        // A game can change a channel's volume
        let module = Module::new(&amiga(&[0], 0, &half)).unwrap();
        assert_eq!((module.channels(), module.volume(0), module.volume(4)), (4, Some(1.0), None));
        assert!(module.set_volume(0, 0.25) && !module.set_volume(4, 1.0));
        let (mut player, mut out) = (Player::new(module), Vec::new());
        while out.len() < 6 * 1920 {
            assert!(player.read(&mut out));
        }
        assert!((loudness(&out, 0, 0..6) / full - 0.25).abs() < 0.01);
    }

    #[test]
    fn envelopes_and_letting_go() {
        // Rises over 10 ticks, is held there, and falls over 10 more once the note is let go
        let envelope = [(0, 0), (10, 64), (20, 0)];
        let cells = [(0, 0, [49, 1, 0, 0, 0]), (4, 0, [97, 0, 0, 0, 0])];
        let out = play(&xm(16, 1, &envelope, 1, 0, &cells), 960 * 50);
        let held = loudness(&out, 0, 12..24);
        assert!(held > 0.05);
        assert!((loudness(&out, 0, 5..6) / held - 0.5).abs() < 0.02);
        assert!((loudness(&out, 0, 29..30) / held - 0.5).abs() < 0.12);
        assert_eq!(loudness(&out, 0, 36..50), 0.0);
        // Without an envelope, letting go silences the note
        let out = play(&xm(16, 1, &[], 0, 0, &cells), 960 * 50);
        assert!(loudness(&out, 0, 0..24) > 0.05);
        assert_eq!(loudness(&out, 0, 25..50), 0.0);
    }

    #[test]
    fn going_to_another_place() {
        let mut cells = vec![(0, 0, 0, C4), (1, 5, 3, [0, 0xD6, 0x14, 0x48])];
        cells.extend((0..60).map(|row| (1, row, 1, [1, 0x53, if row % 3 == 0 { 0x10 } else { 0 }, 0x37])));
        let file = amiga(&[0, 1], 1, &cells);
        let module = Module::new(&file).unwrap();
        let whole = play(&file, usize::MAX / 2);
        assert_eq!(whole.len() as u64, module.total_frames * 2);
        for frame in [0, 1, 959, 960, 400_000, 700_001] {
            let mut player = Player::new(module.clone());
            player.seek(500_000);
            player.seek(frame);
            assert_eq!(player.frame, frame);
            let mut out = Vec::new();
            for _ in 0..20 {
                assert!(player.read(&mut out));
            }
            let from = frame as usize * 2;
            // Volumes that were just changing are there at once
            for (a, b) in out.iter().zip(&whole[from..]).skip(2 * RAMP as usize) {
                assert!((a - b).abs() < 1e-3);
            }
        }
        // At the end it goes back to where the song repeats, without stopping the notes
        let mut player = Player::new(module.clone());
        let mut out = Vec::new();
        while player.read(&mut out) {}
        player.seek(module.loop_start);
        assert_eq!(player.frame, 64 * 6 * 960);
        out.clear();
        assert!(player.read(&mut out));
        assert!(out.iter().any(|&s| s != 0.0));
    }

    #[test]
    fn broken_files() {
        let cells = [(0, 0, [49, 1, 0x40, 0x15, 3]), (1, 1, [60, 1, 0xF3, 0x1B, 0x12]), (3, 1, [97, 0, 0, 0x1D, 0x11])];
        let files = [amiga(&[0, 1], 0, &[(0, 0, 0, C4), (1, 2, 1, [1, 0xAC, 0x19, 5])]), xm(8, 0, &[(0, 9), (5, 64)], 0, 99, &cells)];
        for (which, file) in files.iter().enumerate() {
            for len in (0..file.len()).step_by(7) {
                if let Some(module) = Module::new(&file[..len]) {
                    Player::new(module).read(&mut Vec::new());
                }
            }
            // Any byte can be wrong
            let mut random = 12345u32;
            for _ in 0..1500 {
                let mut file = file.clone();
                for _ in 0..3 {
                    random = random.wrapping_mul(1664525).wrapping_add(1013904223);
                    // Mostly the headers, as most of the rest is empty cells
                    let end = if which == 0 && random & 1 == 0 { 1084 } else { file.len() };
                    file[(random >> 8) as usize % end] = (random >> 3) as u8;
                }
                if let Some(module) = Module::new(&file) {
                    let (mut player, mut out) = (Player::new(module), Vec::new());
                    while out.len() < 40 * 1920 && player.read(&mut out) {}
                    assert!(out.iter().all(|s| s.is_finite()));
                }
            }
        }
    }
}
