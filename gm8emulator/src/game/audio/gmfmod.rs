//! Re-implementation of GMFMODSimple.dll, a GameMaker 8 extension that plays sound effects and music through FMOD
//! Ex. Local patch for the Android port, where the Windows DLL (and FMOD Ex) can't run.
//!
//! Behaviour follows the DLL's documentation and source (as published in a fork of it) and FMOD Ex's rules (notes in
//! the Android port's docs/gmfmod-notes.md):
//! - every argument and return value is a real; handles are positive numbers (the DLL gives out pointers) and a
//!   function returns 1 on success, 0 on error; FMODGetLastError gives the FMOD Ex error code of the last call
//! - FMODSoundAdd(file, threed, streamed) loads a file (a relative path is in the game folder); streamed is 0
//!   (decoded sample), 1 (stream) or 2 (compressed sample). A stream plays once at a time: playing it again stops
//!   the instance that was playing it
//! - FMODSoundPlay / FMODSoundLoop(sound, paused) start an instance and return its handle. Play plays once, Loop
//!   loops forever between the sound's loop points. An instance's handle goes bad once it stops or finishes
//! - lengths are in milliseconds; positions and loop points are fractions of the length (0..1), which the DLL turns
//!   into whole milliseconds; loop ends are included in the loop
//! - volumes are 0..1. An instance plays at its own volume times its sound's "max volume" (taken when it starts or
//!   when its volume is set), times its group's volume, times the master volume. A sound's group (1-4) is taken
//!   when an instance starts; group 0 means the master group
//! - pan is -1..1 with FMOD Ex's rule: a mono sound is panned at constant power (71% on each side in the middle), a
//!   stereo one keeps both sides at 100% in the middle
//! - FMODInstanceAddEffect and FMODGroupAddEffect put an effect after those that an instance or a group already has
//!   and return its handle, which stays good until FMODEffectFree. FMODSoundAddEffect and FMODSoundSetEffects are for
//!   instances started later, whose effects can't be changed (see effects.rs for the effects)
//! - files made by FMODEncryptFile need the password that was set when they were added
//! - 3D sounds play as plain 2D sounds. Spectrum snapshots, recording, tags and the 3D functions aren't
//!   re-implemented (they keep the silent stand-in, which returns 0)

use super::{
    dll_audio::{
        decode::SoundData,
        read_file,
        tracker::Module,
        voice::{VoiceShared, END},
        Output,
    },
    effects::{Controls, Kind},
    mixer::{MixerHandle, Place, BUSES},
};
use crate::gms::formats;
use std::{collections::HashMap, sync::Arc};
use udon::source::{ChannelCount, SampleRate};

/// FMOD Ex error codes (FMOD_RESULT) that FMODGetLastError gives
pub mod error {
    pub const OK: i32 = 0;
    pub const FILE_NOTFOUND: i32 = 23;
    pub const FORMAT: i32 = 25;
    pub const INITIALIZED: i32 = 32;
    pub const INVALID_HANDLE: i32 = 36;
    pub const INVALID_PARAM: i32 = 37;
    pub const UNINITIALIZED: i32 = 79;

    pub fn text(code: i32) -> &'static str {
        match code {
            OK => "No errors.",
            19 => "Error loading file.",
            FILE_NOTFOUND => "File not found.",
            FORMAT => "Unsupported file or audio format.",
            INITIALIZED => "Cannot call this command after System::init.",
            INVALID_HANDLE => "An invalid object handle was used.",
            INVALID_PARAM => "An invalid parameter was passed to this function.",
            UNINITIALIZED => "This command failed because System::init was not called.",
            _ => "Unknown error.",
        }
    }
}

type Result<T> = std::result::Result<T, i32>;

/// Groups 1-4 are the DLL's channel groups; 0 is the master group they're all in.
const GROUPS: usize = BUSES;
/// FMOD Ex can't play more than this many channels at once
const MAX_CHANNELS: f64 = 4093.0;
/// Handles look like pointers and stay within a C `int`; instance handles are never reused.
const FIRST_SOUND: u32 = 0x0200_0000;
const SOUND_STEP: u32 = 0x80;
const FIRST_INSTANCE: u32 = 0x0001_0000;
const FIRST_EFFECT: u32 = 0x0300_0000;
const EFFECT_STEP: u32 = 0x40;
/// Places for effects on a sound
const SOUND_EFFECTS: usize = 10;

fn ms_to_frames(ms: u32, rate: u32) -> u64 {
    u64::from(ms) * u64::from(rate) / 1000
}

fn frames_to_ms(frames: u64, rate: u32) -> u64 {
    frames * 1000 / u64::from(rate.max(1))
}

/// Left and right gains for a pan position (FMOD Ex: constant power for mono, a fade of the other side for stereo).
fn pan_gains(channels: usize, pan: f64) -> (f64, f64) {
    if channels == 1 {
        let angle = (pan + 1.0) * std::f64::consts::FRAC_PI_4;
        (angle.cos(), angle.sin())
    } else {
        ((1.0 - pan).min(1.0), (1.0 + pan).min(1.0))
    }
}

/// The DLL turns a handle (a real) back into a pointer by truncating it.
fn handle(value: f64) -> Option<u32> {
    (value >= 1.0 && value < 4294967296.0).then(|| value as u32)
}

/// The end of a file made by FMODEncryptFile, after the hash of its password
const ENCRYPTED: &[u8] = b"FMODSIMPLEPW";
const HASH_LEN: usize = 40;

/// The hashes of a password, forwards and backwards, that files are encrypted with
fn password_hashes(password: &[u8]) -> [Vec<u8>; 2] {
    let hash = |text: &[u8]| formats::hex(&formats::sha1(text)).to_ascii_uppercase().into_bytes();
    [hash(password), hash(&password.iter().rev().copied().collect::<Vec<u8>>())]
}

fn apply_hashes(data: &mut [u8], [a, b]: &[Vec<u8>; 2]) {
    for (byte, (a, b)) in data.iter_mut().zip(a.iter().zip(b).cycle()) {
        *byte ^= a ^ b;
    }
}

/// Decrypts a file if it's encrypted and the password is right.
fn decrypt(mut file: Vec<u8>, password: &[u8]) -> Vec<u8> {
    if let Some(end) = file.strip_suffix(ENCRYPTED).and_then(|rest| rest.len().checked_sub(HASH_LEN)) {
        let hashes = password_hashes(password);
        if end > 0 && file[end..end + HASH_LEN] == hashes[0] {
            // The byte before the hash isn't part of the file
            file.truncate(end - 1);
            apply_hashes(&mut file, &hashes);
        }
    }
    file
}

fn encrypt(mut file: Vec<u8>, password: &[u8]) -> Vec<u8> {
    let hashes = password_hashes(password);
    file.push(0xFF);
    apply_hashes(&mut file, &hashes);
    file.extend_from_slice(&hashes[0]);
    file.extend_from_slice(ENCRYPTED);
    file
}

/// The number of a channel or parameter
fn small_number(value: f64) -> Option<usize> {
    (value > -1.0 && value < 65536.0).then(|| value as usize)
}

/// What a sound file is like, and where its loop points (fractions of the length) fall in it.
#[derive(Clone, Copy)]
struct Format {
    channels: usize,
    rate: u32,
    frames: u64,
    length_ms: u32,
}

impl Format {
    fn of(data: &SoundData) -> Self {
        let (rate, frames) = (data.sample_rate(), data.total_frames());
        Self { channels: data.channels(), rate, frames, length_ms: frames_to_ms(frames, rate).min(u32::MAX.into()) as u32 }
    }

    /// Loop points as frames (the end included), from fractions of the length: the DLL makes them whole
    /// milliseconds, which FMOD Ex turns into frames.
    fn loop_points(&self, start: f64, end: f64) -> Result<(u64, u64)> {
        if !(0.0..=1.0).contains(&start) || !(end > start && end <= 1.0) {
            return Err(error::INVALID_PARAM)
        }
        let length = f64::from(self.length_ms);
        let start = ms_to_frames((start * length) as u32, self.rate);
        let end = ms_to_frames((end * length) as u32, self.rate).min(self.frames.saturating_sub(1));
        if start >= end {
            return Err(error::INVALID_PARAM)
        }
        Ok((start, end))
    }
}

struct Sound {
    path: String,
    password: Vec<u8>,
    /// The file; a streamed sound only keeps it while it plays (FMOD reads streams from the file as they play), unless
    /// it's a song, whose channels can have volumes of their own
    data: Option<SoundData>,
    format: Format,
    streamed: bool,
    threed: bool,
    max_volume: f64,
    group: usize,
    loop_points: (u64, u64),
    loop_count: i32,
    effects: [Option<Kind>; SOUND_EFFECTS],
}

impl Sound {
    fn data(&mut self) -> Result<SoundData> {
        if let Some(data) = &self.data {
            return Ok(data.clone())
        }
        let file = read_file(&self.path).map(|file| decrypt(file, &self.password));
        let data = file.and_then(SoundData::new).ok_or(error::FILE_NOTFOUND)?;
        self.data = Some(data.clone());
        Ok(data)
    }

    fn song(&mut self) -> Result<Arc<Module>> {
        match self.data()? {
            SoundData::Tracker(module) => Ok(module),
            _ => Err(error::FORMAT),
        }
    }
}

struct Instance {
    sound: u32,
    format: Format,
    group: usize,
    /// Started by FMODSoundLoop (FMOD_LOOP_NORMAL), not FMODSoundPlay, which plays once whatever its loop settings
    looping: bool,
    /// The channel volume: the instance's own volume times its sound's max volume
    volume: f64,
    pan: f64,
    muted: bool,
    paused: bool,
    freq: f64,
    loop_points: (u64, u64),
    loop_count: i32,
    /// Start order, for taking over the oldest instance when every channel is busy
    serial: u64,
    voice: Option<(u64, Arc<VoiceShared>)>,
}

impl Instance {
    /// Played to its end (or dropped by the mixer). Without a voice (no sound output) it never ends by itself.
    fn finished(&self) -> bool {
        self.voice.as_ref().map_or(false, |(_, voice)| voice.finished())
    }

    fn position(&self) -> u64 {
        self.voice.as_ref().map_or(0, |(_, voice)| voice.position())
    }

    fn loops_left(&self) -> i32 {
        match &self.voice {
            Some((_, voice)) if self.looping => voice.loop_count().clamp(-1, i32::MAX.into()) as i32,
            _ => self.loop_count,
        }
    }
}

#[derive(Clone, Copy)]
struct Group {
    volume: f64,
    paused: bool,
    muted: bool,
    pitch: f64,
}

impl Default for Group {
    fn default() -> Self {
        Self { volume: 1.0, paused: false, muted: false, pitch: 1.0 }
    }
}

pub struct GmFmod {
    inited: bool,
    max_instances: usize,
    sounds: HashMap<u32, Sound>,
    instances: HashMap<u32, Instance>,
    groups: [Group; GROUPS],
    effects: HashMap<u32, Arc<Controls>>,
    password: Vec<u8>,
    next_sound: u32,
    next_instance: u32,
    next_effect: u32,
    serial: u64,
    /// An instance went away since streamed sounds last let go of their files
    released: bool,
    last_error: i32,
    output: Output,
}

impl GmFmod {
    /// `enabled`: whether sounds are actually played (they're still tracked if not).
    pub fn new(mixer: MixerHandle, rate: SampleRate, channels: ChannelCount, enabled: bool) -> Self {
        Self {
            inited: false,
            max_instances: 1,
            sounds: HashMap::new(),
            instances: HashMap::new(),
            groups: [Group::default(); GROUPS],
            effects: HashMap::new(),
            password: Vec::new(),
            next_sound: FIRST_SOUND,
            next_instance: FIRST_INSTANCE,
            next_effect: FIRST_EFFECT,
            serial: 0,
            released: false,
            last_error: error::OK,
            output: Output::new(mixer, rate, channels, enabled),
        }
    }

    /// Runs a DLL function: remembers its error code and gives 0 for an error.
    fn call(&mut self, f: impl FnOnce(&mut Self) -> Result<f64>) -> f64 {
        match f(self) {
            Ok(value) => {
                self.last_error = error::OK;
                value
            },
            Err(code) => {
                self.last_error = code;
                0.0
            },
        }
    }

    fn require_init(&self) -> Result<()> {
        if self.inited { Ok(()) } else { Err(error::UNINITIALIZED) }
    }

    fn sound_key(&self, sound: f64) -> Result<u32> {
        self.require_init()?;
        handle(sound).filter(|h| self.sounds.contains_key(h)).ok_or(error::INVALID_HANDLE)
    }

    fn sound_mut(&mut self, sound: f64) -> Result<&mut Sound> {
        let key = self.sound_key(sound)?;
        Ok(self.sounds.get_mut(&key).unwrap())
    }

    /// The instance a handle names, if it's still playing (or paused).
    fn instance_key(&mut self, instance: f64) -> Result<u32> {
        self.require_init()?;
        let key = handle(instance).ok_or(error::INVALID_HANDLE)?;
        match self.instances.get(&key) {
            Some(inst) if inst.finished() => {
                self.remove_instance(key);
                Err(error::INVALID_HANDLE)
            },
            Some(_) => Ok(key),
            None => Err(error::INVALID_HANDLE),
        }
    }

    /// Changes an instance, then passes the change on to its voice.
    fn with_instance(&mut self, instance: f64, f: impl FnOnce(&mut Instance) -> Result<f64>) -> f64 {
        self.call(|s| {
            let key = s.instance_key(instance)?;
            let value = f(s.instances.get_mut(&key).unwrap())?;
            s.update_voice(key);
            Ok(value)
        })
    }

    /// Reads something about an instance.
    fn read_instance(&mut self, instance: f64, f: impl FnOnce(&Instance, &Self) -> f64) -> f64 {
        self.call(|s| {
            let key = s.instance_key(instance)?;
            Ok(f(&s.instances[&key], s))
        })
    }

    /// Gains, pause and rate for an instance's voice, with its group and the master group applied.
    fn mix(&self, inst: &Instance) -> ((f32, f32), bool, u32) {
        let master = self.groups[0];
        let group = if inst.group == 0 { Group::default() } else { self.groups[inst.group] };
        let muted = inst.muted || group.muted || master.muted;
        let volume = if muted { 0.0 } else { inst.volume * group.volume * master.volume };
        let (left, right) = pan_gains(inst.format.channels, inst.pan);
        let paused = inst.paused || group.paused || master.paused;
        let freq = (inst.freq * group.pitch * master.pitch).round().clamp(0.0, f64::from(u32::MAX)) as u32;
        (((volume * left) as f32, (volume * right) as f32), paused, freq)
    }

    fn update_voice(&self, key: u32) {
        let inst = &self.instances[&key];
        if let Some((_, voice)) = &inst.voice {
            let (gains, paused, freq) = self.mix(inst);
            voice.set_gains(gains);
            voice.set_paused(paused);
            voice.set_freq(freq);
        }
    }

    fn update_voices(&self) {
        for &key in self.instances.keys() {
            self.update_voice(key);
        }
    }

    fn remove_instance(&mut self, key: u32) {
        if let Some(inst) = self.instances.remove(&key) {
            if let Some((id, _)) = inst.voice {
                self.output.stop(id);
            }
            self.released = true;
        }
    }

    /// Stops every instance `which` picks.
    fn stop_where(&mut self, which: impl Fn(&Instance) -> bool) {
        let keys: Vec<u32> = self.instances.iter().filter(|(_, inst)| which(inst)).map(|(&key, _)| key).collect();
        for key in keys {
            self.remove_instance(key);
        }
    }

    /// Forgets instances that have played to their end, and lets streamed sounds that nothing plays any more go of
    /// their files.
    fn reap(&mut self) {
        self.stop_where(Instance::finished);
        if std::mem::take(&mut self.released) {
            let playing: Vec<u32> = self.instances.values().map(|inst| inst.sound).collect();
            for (key, sound) in self.sounds.iter_mut() {
                if sound.streamed && !playing.contains(key) && !matches!(sound.data, Some(SoundData::Tracker(_))) {
                    sound.data = None;
                }
            }
        }
    }

    fn group_index(group: f64, master_allowed: bool) -> Result<usize> {
        let lowest = if master_allowed { 0.0 } else { 1.0 };
        if group >= lowest && group <= 4.0 { Ok(group as usize) } else { Err(error::INVALID_PARAM) }
    }

    /// Sets something on a group (0: the master group) and passes it on to the voices.
    fn set_group(&mut self, group: f64, f: impl FnOnce(&mut Group)) -> f64 {
        self.call(|s| {
            s.require_init()?;
            f(&mut s.groups[Self::group_index(group, true)?]);
            s.update_voices();
            Ok(1.0)
        })
    }

    fn read_group(&mut self, group: f64, f: impl FnOnce(&Group) -> f64) -> f64 {
        self.call(|s| {
            s.require_init()?;
            Ok(f(&s.groups[Self::group_index(group, true)?]))
        })
    }

    /// Changes every instance in a group (0: all of them).
    fn override_group(&mut self, group: f64, f: impl Fn(&mut Instance)) -> f64 {
        self.call(|s| {
            s.require_init()?;
            let group = Self::group_index(group, true)?;
            for inst in s.instances.values_mut().filter(|inst| group == 0 || inst.group == group) {
                f(inst);
            }
            s.update_voices();
            Ok(1.0)
        })
    }

    // ---- System

    pub fn init(&mut self, max_sounds: f64) -> f64 {
        self.call(|s| {
            if s.inited {
                return Err(error::INITIALIZED)
            }
            s.inited = true;
            s.max_instances = max_sounds.clamp(1.0, MAX_CHANNELS) as usize;
            s.groups = [Group::default(); GROUPS];
            Ok(1.0)
        })
    }

    /// Shuts everything down (FMOD releases every sound); FMODinit has to be called again to use it.
    pub fn free(&mut self) -> f64 {
        self.call(|s| {
            s.require_init()?;
            s.stop_where(|_| true);
            s.sounds.clear();
            for (id, _) in s.effects.drain() {
                s.output.remove_effect(id);
            }
            s.inited = false;
            Ok(1.0)
        })
    }

    pub fn update(&mut self) -> f64 {
        self.call(|s| {
            s.require_init()?;
            s.reap();
            Ok(1.0)
        })
    }

    pub fn last_error(&self) -> f64 {
        self.last_error.into()
    }

    pub fn error_string(code: f64) -> &'static str {
        error::text(code as i32)
    }

    /// Instances playing (paused ones count, as with FMOD).
    pub fn num_instances(&mut self) -> f64 {
        self.call(|s| {
            s.require_init()?;
            s.reap();
            Ok(s.instances.len() as f64)
        })
    }

    // ---- Sounds

    pub fn sound_add(&mut self, path: &str, threed: f64, streamed: f64) -> f64 {
        self.call(|s| {
            s.require_init()?;
            if streamed != 0.0 && streamed != 1.0 && streamed != 2.0 {
                return Err(error::INVALID_PARAM)
            }
            let bytes = read_file(path).ok_or_else(|| {
                eprintln!("GMFMODSimple: couldn't find {}", path);
                error::FILE_NOTFOUND
            })?;
            let data = SoundData::new(decrypt(bytes, &s.password)).ok_or_else(|| {
                eprintln!("GMFMODSimple: can't read {}", path);
                error::FORMAT
            })?;
            let streamed = streamed == 1.0;
            let key = s.next_sound;
            s.next_sound = s.next_sound.wrapping_add(SOUND_STEP).max(FIRST_SOUND);
            s.sounds.insert(key, Sound {
                path: path.into(),
                password: s.password.clone(),
                format: Format::of(&data),
                loop_points: (data.loop_start(), END),
                data: if streamed && !matches!(data, SoundData::Tracker(_)) { None } else { Some(data) },
                streamed,
                threed: threed != 0.0,
                max_volume: 1.0,
                group: 0,
                loop_count: -1,
                effects: [None; SOUND_EFFECTS],
            });
            Ok(key.into())
        })
    }

    /// Frees a sound, stopping whatever plays it.
    pub fn sound_free(&mut self, sound: f64) -> f64 {
        self.call(|s| {
            let key = s.sound_key(sound)?;
            s.stop_where(|inst| inst.sound == key);
            s.sounds.remove(&key);
            Ok(1.0)
        })
    }

    /// Starts an instance. `looping`: the loop count for FMOD_LOOP_NORMAL, or `None` to play once.
    fn start(&mut self, sound: f64, paused: bool, looping: Option<i32>) -> Result<f64> {
        let key = self.sound_key(sound)?;
        let sound = self.sounds.get_mut(&key).unwrap();
        let data = sound.data()?;
        let (format, streamed) = (sound.format, sound.streamed);
        let effects: Vec<_> = sound.effects.iter().flatten().map(|&kind| Arc::new(Controls::new(kind))).collect();
        let inst = Instance {
            sound: key,
            format,
            group: sound.group,
            looping: looping.is_some(),
            volume: sound.max_volume,
            pan: 0.0,
            muted: false,
            paused,
            freq: format.rate.into(),
            loop_points: sound.loop_points,
            loop_count: looping.unwrap_or(sound.loop_count),
            serial: self.serial,
            voice: None,
        };
        self.serial += 1;

        // A stream can only play once at a time; and when every channel is busy, FMOD takes over the oldest one
        self.reap();
        if streamed {
            self.stop_where(|other| other.sound == key);
        }
        while self.instances.len() >= self.max_instances {
            let Some((&oldest, _)) = self.instances.iter().min_by_key(|(_, inst)| inst.serial) else { break };
            self.remove_instance(oldest);
        }

        let handle = self.next_instance;
        self.next_instance = self.next_instance.wrapping_add(1).max(FIRST_INSTANCE);
        let (gains, paused, freq) = self.mix(&inst);
        let shared = Arc::new(VoiceShared::new(gains, freq, 0));
        shared.set_paused(paused);
        if let Some(count) = looping {
            shared.set_loop(inst.loop_points.0, inst.loop_points.1);
            shared.set_loop_count(count.into());
        }
        let voice = self
            .output
            .start_on(Some(inst.group), &effects, data.decoder(), format.channels, shared.clone())
            .map(|id| (id, shared));
        self.instances.insert(handle, Instance { voice, ..inst });
        Ok(handle.into())
    }

    pub fn sound_play(&mut self, sound: f64, paused: f64) -> f64 {
        self.call(|s| s.start(sound, paused != 0.0, None))
    }

    pub fn sound_loop(&mut self, sound: f64, paused: f64) -> f64 {
        self.call(|s| s.start(sound, paused != 0.0, Some(-1)))
    }

    /// A paused instance with the sound's own loop settings.
    pub fn sound_instantiate(&mut self, sound: f64) -> f64 {
        self.call(|s| {
            let count = s.sound_mut(sound)?.loop_count;
            s.start(sound, true, Some(count))
        })
    }

    pub fn sound_set_max_volume(&mut self, sound: f64, volume: f64) -> f64 {
        self.call(|s| {
            s.sound_mut(sound)?.max_volume = volume.clamp(0.0, 1.0);
            Ok(1.0)
        })
    }

    pub fn sound_get_max_volume(&mut self, sound: f64) -> f64 {
        self.call(|s| Ok(s.sound_mut(sound)?.max_volume))
    }

    pub fn sound_set_group(&mut self, sound: f64, group: f64) -> f64 {
        self.call(|s| {
            let group = Self::group_index(group, false)?;
            s.sound_mut(sound)?.group = group;
            Ok(1.0)
        })
    }

    pub fn sound_get_length(&mut self, sound: f64) -> f64 {
        self.call(|s| Ok(s.sound_mut(sound)?.format.length_ms.into()))
    }

    /// Loop points for instances started later, as fractions of the length.
    pub fn sound_set_loop_points(&mut self, sound: f64, start: f64, end: f64) -> f64 {
        self.call(|s| {
            let sound = s.sound_mut(sound)?;
            sound.loop_points = sound.format.loop_points(start, end)?;
            Ok(1.0)
        })
    }

    pub fn sound_set_loop_count(&mut self, sound: f64, count: f64) -> f64 {
        self.call(|s| {
            let sound = s.sound_mut(sound)?;
            if count < -1.0 {
                return Err(error::INVALID_PARAM)
            }
            sound.loop_count = count.min(f64::from(i32::MAX)) as i32;
            Ok(1.0)
        })
    }

    pub fn sound_get_loop_count(&mut self, sound: f64) -> f64 {
        self.call(|s| Ok(s.sound_mut(sound)?.loop_count.into()))
    }

    pub fn sound_is_streamed(&mut self, sound: f64) -> f64 {
        self.call(|s| Ok(f64::from(u8::from(s.sound_mut(sound)?.streamed))))
    }

    pub fn sound_is_3d(&mut self, sound: f64) -> f64 {
        self.call(|s| Ok(f64::from(u8::from(s.sound_mut(sound)?.threed))))
    }

    pub fn sound_get_num_channels(&mut self, sound: f64) -> f64 {
        self.call(|s| Ok(s.sound_mut(sound)?.format.channels as f64))
    }

    /// For functions that only need a valid sound (3D settings and the like, which have no effect here).
    pub fn sound_accept(&mut self, sound: f64) -> f64 {
        self.call(|s| s.sound_key(sound).map(|_| 1.0))
    }

    /// Puts an effect on instances started later. `old`: see `Kind::from_number`.
    pub fn sound_add_effect(&mut self, sound: f64, number: f64, place: f64, old: bool) -> f64 {
        self.call(|s| {
            let sound = s.sound_mut(sound)?;
            let kind = Self::effect_kind(number, old)?;
            if !(0.0..SOUND_EFFECTS as f64).contains(&place) {
                return Err(error::INVALID_PARAM)
            }
            sound.effects[place as usize] = Some(kind);
            Ok(1.0)
        })
    }

    /// The same with GameMaker's effect flags (se_chorus and so on).
    pub fn sound_set_effects(&mut self, sound: f64, flags: f64) -> f64 {
        self.call(|s| {
            let effects = [
                (1, Kind::Chorus),
                (2, Kind::Echo),
                (4, Kind::Flange),
                (8, Kind::Distortion),
                (16, Kind::Reverb),
                (64, Kind::HighPass),
            ];
            let sound = s.sound_mut(sound)?;
            sound.effects = [None; SOUND_EFFECTS];
            let chosen = effects.iter().filter(|(flag, _)| flags as i32 & flag != 0);
            for (place, (_, kind)) in sound.effects.iter_mut().zip(chosen) {
                *place = Some(*kind);
            }
            Ok(1.0)
        })
    }

    pub fn sound_get_music_num_channels(&mut self, sound: f64) -> f64 {
        self.call(|s| Ok(s.sound_mut(sound)?.song()?.channels() as f64))
    }

    pub fn sound_get_music_channel_volume(&mut self, sound: f64, channel: f64) -> f64 {
        self.call(|s| {
            let song = s.sound_mut(sound)?.song()?;
            small_number(channel).and_then(|i| song.volume(i)).map(f64::from).ok_or(error::INVALID_PARAM)
        })
    }

    pub fn sound_set_music_channel_volume(&mut self, sound: f64, channel: f64, volume: f64) -> f64 {
        self.call(|s| {
            let song = s.sound_mut(sound)?.song()?;
            match small_number(channel) {
                Some(i) if song.set_volume(i, volume.clamp(0.0, 1.0) as f32) => Ok(1.0),
                _ => Err(error::INVALID_PARAM),
            }
        })
    }

    /// The password for files that are added from now on.
    pub fn set_password(&mut self, password: &[u8]) -> f64 {
        self.password = password.into();
        1.0
    }

    /// Writes an encrypted copy of a file. Doesn't change what FMODGetLastError gives.
    pub fn encrypt_file(from: &str, to: &str, password: &[u8]) -> f64 {
        let done = read_file(from).map_or(false, |file| std::fs::write(to, encrypt(file, password)).is_ok());
        done.into()
    }

    // ---- Effects

    fn effect_kind(number: f64, old: bool) -> Result<Kind> {
        Kind::from_number(number as u32, old).ok_or_else(|| {
            eprintln!("GMFMODSimple: there's no effect number {}", number);
            error::INVALID_PARAM
        })
    }

    fn add_effect(&mut self, place: Option<Place>, number: f64, old: bool) -> Result<f64> {
        let controls = Arc::new(Controls::new(Self::effect_kind(number, old)?));
        let key = self.next_effect;
        self.next_effect = self.next_effect.wrapping_add(EFFECT_STEP).max(FIRST_EFFECT);
        if let Some(place) = place {
            self.output.add_effect(place, controls.clone(), key);
        }
        self.effects.insert(key, controls);
        Ok(key.into())
    }

    pub fn instance_add_effect(&mut self, instance: f64, number: f64, old: bool) -> f64 {
        self.call(|s| {
            let key = s.instance_key(instance)?;
            let place = s.instances[&key].voice.as_ref().map(|(id, _)| Place::External(*id));
            s.add_effect(place, number, old)
        })
    }

    pub fn group_add_effect(&mut self, group: f64, number: f64, old: bool) -> f64 {
        self.call(|s| {
            s.require_init()?;
            let group = Self::group_index(group, true)?;
            s.add_effect(Some(Place::Bus(group)), number, old)
        })
    }

    fn with_effect(&mut self, effect: f64, f: impl FnOnce(&Controls) -> Result<f64>) -> f64 {
        self.call(|s| {
            s.require_init()?;
            f(handle(effect).and_then(|key| s.effects.get(&key)).ok_or(error::INVALID_HANDLE)?)
        })
    }

    pub fn effect_free(&mut self, effect: f64) -> f64 {
        self.call(|s| {
            s.require_init()?;
            let key = handle(effect).filter(|key| s.effects.remove(key).is_some()).ok_or(error::INVALID_HANDLE)?;
            s.output.remove_effect(key);
            Ok(1.0)
        })
    }

    /// An effect that isn't active silences what goes through it.
    pub fn effect_set_active(&mut self, effect: f64, active: f64) -> f64 {
        self.with_effect(effect, |e| {
            e.set_active(active != 0.0);
            Ok(1.0)
        })
    }

    pub fn effect_get_active(&mut self, effect: f64) -> f64 {
        self.with_effect(effect, |e| Ok(e.active().into()))
    }

    /// An effect that's bypassed leaves what goes through it as it is.
    pub fn effect_set_bypass(&mut self, effect: f64, bypass: f64) -> f64 {
        self.with_effect(effect, |e| {
            e.set_bypass(bypass != 0.0);
            Ok(1.0)
        })
    }

    pub fn effect_get_bypass(&mut self, effect: f64) -> f64 {
        self.with_effect(effect, |e| Ok(e.bypass().into()))
    }

    pub fn effect_reset(&mut self, effect: f64) -> f64 {
        self.with_effect(effect, |e| {
            e.reset();
            Ok(1.0)
        })
    }

    pub fn effect_num_params(&mut self, effect: f64) -> f64 {
        self.with_effect(effect, |e| Ok(e.kind().settings().len() as f64))
    }

    pub fn effect_get_param(&mut self, effect: f64, param: f64) -> f64 {
        self.with_effect(effect, |e| {
            small_number(param).and_then(|i| e.value(i)).map(f64::from).ok_or(error::INVALID_PARAM)
        })
    }

    pub fn effect_set_param(&mut self, effect: f64, param: f64, value: f64) -> f64 {
        self.with_effect(effect, |e| match small_number(param) {
            Some(i) if e.set_value(i, value as f32) => Ok(1.0),
            _ => Err(error::INVALID_PARAM),
        })
    }

    /// The lowest or highest value of a parameter.
    pub fn effect_param_limit(&mut self, effect: f64, param: f64, highest: bool) -> f64 {
        self.with_effect(effect, |e| {
            let range = small_number(param).and_then(|i| e.kind().settings().get(i)).ok_or(error::INVALID_PARAM)?;
            Ok(f64::from(if highest { range.1 } else { range.0 }))
        })
    }

    // ---- Instances

    /// For functions about an instance that have nothing to tell here (tags).
    pub fn instance_nothing(&mut self, instance: f64) -> f64 {
        self.read_instance(instance, |_, _| 0.0)
    }

    pub fn instance_stop(&mut self, instance: f64) -> f64 {
        self.call(|s| {
            let key = s.instance_key(instance)?;
            s.remove_instance(key);
            Ok(1.0)
        })
    }

    pub fn instance_is_playing(&mut self, instance: f64) -> f64 {
        self.read_instance(instance, |_, _| 1.0)
    }

    pub fn instance_set_paused(&mut self, instance: f64, paused: f64) -> f64 {
        self.with_instance(instance, |inst| {
            inst.paused = paused != 0.0;
            Ok(1.0)
        })
    }

    pub fn instance_get_paused(&mut self, instance: f64) -> f64 {
        self.read_instance(instance, |inst, _| f64::from(u8::from(inst.paused)))
    }

    pub fn instance_set_muted(&mut self, instance: f64, muted: f64) -> f64 {
        self.with_instance(instance, |inst| {
            inst.muted = muted != 0.0;
            Ok(1.0)
        })
    }

    pub fn instance_get_muted(&mut self, instance: f64) -> f64 {
        self.read_instance(instance, |inst, _| f64::from(u8::from(inst.muted)))
    }

    /// The instance's own volume (0..1) times its sound's max volume as it is now.
    pub fn instance_set_volume(&mut self, instance: f64, volume: f64) -> f64 {
        self.call(|s| {
            let key = s.instance_key(instance)?;
            let max_volume = s.sounds.get(&s.instances[&key].sound).map_or(1.0, |sound| sound.max_volume);
            s.instances.get_mut(&key).unwrap().volume = volume.clamp(0.0, 1.0) * max_volume;
            s.update_voice(key);
            Ok(1.0)
        })
    }

    pub fn instance_get_volume(&mut self, instance: f64) -> f64 {
        self.read_instance(instance, |inst, s| {
            let max_volume = s.sounds.get(&inst.sound).map_or(1.0, |sound| sound.max_volume);
            if max_volume > 0.0 { inst.volume / max_volume } else { 0.0 }
        })
    }

    pub fn instance_set_pan(&mut self, instance: f64, pan: f64) -> f64 {
        self.with_instance(instance, |inst| {
            if !(-1.0..=1.0).contains(&pan) {
                return Err(error::INVALID_PARAM)
            }
            inst.pan = pan;
            Ok(1.0)
        })
    }

    pub fn instance_get_pan(&mut self, instance: f64) -> f64 {
        self.read_instance(instance, |inst, _| inst.pan)
    }

    pub fn instance_set_frequency(&mut self, instance: f64, freq: f64) -> f64 {
        self.with_instance(instance, |inst| {
            // FMOD plays backwards at a negative frequency, which isn't supported here
            inst.freq = if freq.is_finite() { freq.max(0.0) } else { 0.0 };
            Ok(1.0)
        })
    }

    pub fn instance_get_frequency(&mut self, instance: f64) -> f64 {
        self.read_instance(instance, |inst, _| inst.freq)
    }

    /// A multiple of the sound's own rate.
    pub fn instance_set_pitch(&mut self, instance: f64, pitch: f64) -> f64 {
        self.with_instance(instance, |inst| {
            let freq = f64::from(inst.format.rate) * pitch;
            inst.freq = if freq.is_finite() { freq.max(0.0) } else { 0.0 };
            Ok(1.0)
        })
    }

    pub fn instance_get_pitch(&mut self, instance: f64) -> f64 {
        self.read_instance(instance, |inst, _| inst.freq / f64::from(inst.format.rate.max(1)))
    }

    /// Position as a fraction of the length (whole milliseconds, as the DLL reads it).
    pub fn instance_get_position(&mut self, instance: f64) -> f64 {
        self.read_instance(instance, |inst, _| {
            frames_to_ms(inst.position(), inst.format.rate) as f64 / f64::from(inst.format.length_ms.max(1))
        })
    }

    pub fn instance_set_position(&mut self, instance: f64, position: f64) -> f64 {
        self.with_instance(instance, |inst| {
            if !(0.0..=1.0).contains(&position) {
                return Err(error::INVALID_PARAM)
            }
            let ms = (position * f64::from(inst.format.length_ms)) as u32;
            if let Some((_, voice)) = &inst.voice {
                voice.seek(ms_to_frames(ms, inst.format.rate).min(inst.format.frames));
            }
            Ok(1.0)
        })
    }

    pub fn instance_set_loop_points(&mut self, instance: f64, start: f64, end: f64) -> f64 {
        self.with_instance(instance, |inst| {
            inst.loop_points = inst.format.loop_points(start, end)?;
            if let Some((_, voice)) = &inst.voice {
                voice.set_loop(inst.loop_points.0, inst.loop_points.1);
            }
            Ok(1.0)
        })
    }

    /// -1 loops forever, 0 plays on to the end, more loops that many more times. Only an instance started by
    /// FMODSoundLoop loops at all.
    pub fn instance_set_loop_count(&mut self, instance: f64, count: f64) -> f64 {
        self.with_instance(instance, |inst| {
            if count < -1.0 {
                return Err(error::INVALID_PARAM)
            }
            inst.loop_count = count.min(f64::from(i32::MAX)) as i32;
            if let (Some((_, voice)), true) = (&inst.voice, inst.looping) {
                voice.set_loop_count(inst.loop_count.into());
            }
            Ok(1.0)
        })
    }

    pub fn instance_get_loop_count(&mut self, instance: f64) -> f64 {
        self.read_instance(instance, |inst, _| inst.loops_left().into())
    }

    pub fn instance_get_sound(&mut self, instance: f64) -> f64 {
        self.read_instance(instance, |inst, _| inst.sound.into())
    }

    pub fn instance_sound_get_length(&mut self, instance: f64) -> f64 {
        self.read_instance(instance, |inst, _| inst.format.length_ms.into())
    }

    /// How loud the instance is, all volumes taken together.
    pub fn instance_get_audibility(&mut self, instance: f64) -> f64 {
        self.read_instance(instance, |inst, s| {
            let ((left, right), paused, _) = s.mix(inst);
            if paused { 0.0 } else { f64::from(left.max(right)) }
        })
    }

    /// For functions that only need a valid instance (3D settings and the like, which have no effect here).
    pub fn instance_accept(&mut self, instance: f64) -> f64 {
        self.read_instance(instance, |_, _| 1.0)
    }

    // ---- Groups (0 is the master group)

    pub fn group_set_volume(&mut self, group: f64, volume: f64) -> f64 {
        self.set_group(group, |g| g.volume = volume.clamp(0.0, 1.0))
    }

    pub fn group_get_volume(&mut self, group: f64) -> f64 {
        self.read_group(group, |g| g.volume)
    }

    pub fn group_set_paused(&mut self, group: f64, paused: f64) -> f64 {
        self.set_group(group, |g| g.paused = paused != 0.0)
    }

    pub fn group_get_paused(&mut self, group: f64) -> f64 {
        self.read_group(group, |g| f64::from(u8::from(g.paused)))
    }

    pub fn group_set_muted(&mut self, group: f64, muted: f64) -> f64 {
        self.set_group(group, |g| g.muted = muted != 0.0)
    }

    pub fn group_get_muted(&mut self, group: f64) -> f64 {
        self.read_group(group, |g| f64::from(u8::from(g.muted)))
    }

    pub fn group_set_pitch(&mut self, group: f64, pitch: f64) -> f64 {
        self.set_group(group, |g| g.pitch = if pitch.is_finite() { pitch.max(0.0) } else { 1.0 })
    }

    pub fn group_get_pitch(&mut self, group: f64) -> f64 {
        self.read_group(group, |g| g.pitch)
    }

    /// Sets the pan of every instance playing in the group now.
    pub fn group_set_pan(&mut self, group: f64, pan: f64) -> f64 {
        if !(-1.0..=1.0).contains(&pan) {
            self.last_error = error::INVALID_PARAM;
            return 0.0
        }
        self.override_group(group, |inst| inst.pan = pan)
    }

    /// Sets the frequency of every instance playing in the group now.
    pub fn group_set_frequency(&mut self, group: f64, freq: f64) -> f64 {
        let freq = if freq.is_finite() { freq.max(0.0) } else { 0.0 };
        self.override_group(group, |inst| inst.freq = freq)
    }

    pub fn group_stop(&mut self, group: f64) -> f64 {
        self.call(|s| {
            s.require_init()?;
            let group = Self::group_index(group, true)?;
            s.stop_where(|inst| group == 0 || inst.group == group);
            Ok(1.0)
        })
    }

    pub fn all_stop(&mut self) -> f64 {
        self.group_stop(0.0)
    }

    pub fn master_set_volume(&mut self, volume: f64) -> f64 {
        self.group_set_volume(0.0, volume)
    }

    /// For functions that have no effect here but succeed once the system is up (listener settings and the like).
    pub fn accept(&mut self) -> f64 {
        self.call(|s| s.require_init().map(|()| 1.0))
    }
}

#[cfg(test)]
mod tests {
    use super::{super::mixer::Mixer, *};
    use std::sync::atomic::AtomicU32;
    use udon::source::Source;

    const OUT_RATE: u32 = 48000;

    /// A 44100 Hz 16-bit WAV of `frames` frames with every sample at `level`.
    fn write_wav(name: &str, channels: u16, frames: u32, level: i16) -> String {
        let mut file = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0".to_vec();
        file.extend_from_slice(&channels.to_le_bytes());
        file.extend_from_slice(&44100u32.to_le_bytes());
        file.extend_from_slice(&(44100u32 * 2 * u32::from(channels)).to_le_bytes());
        file.extend_from_slice(&(2 * channels).to_le_bytes());
        file.extend_from_slice(b"\x10\0data");
        file.extend_from_slice(&(frames * 2 * u32::from(channels)).to_le_bytes());
        for _ in 0..frames * u32::from(channels) {
            file.extend_from_slice(&level.to_le_bytes());
        }
        let path = std::env::temp_dir().join(format!("gm8-gmfmod-test-{}-{}.wav", std::process::id(), name));
        std::fs::write(&path, file).unwrap();
        path.to_string_lossy().into_owned()
    }

    struct Rig {
        fmod: GmFmod,
        mixer: Mixer,
        files: Vec<String>,
    }

    impl Rig {
        fn new() -> Self {
            let rate = SampleRate::new(OUT_RATE).unwrap();
            let channels = ChannelCount::new(2).unwrap();
            let (mixer, handle) = Mixer::new(rate, channels, Arc::new(AtomicU32::new(1.0f32.to_bits())));
            let mut fmod = GmFmod::new(handle, rate, channels, true);
            assert_eq!(fmod.init(100.0), 1.0);
            Self { fmod, mixer, files: Vec::new() }
        }

        fn add(&mut self, name: &str, channels: u16, frames: u32, level: i16, streamed: f64) -> f64 {
            let path = write_wav(name, channels, frames, level);
            let sound = self.fmod.sound_add(&path, 0.0, streamed);
            self.files.push(path);
            assert!(sound > 0.0, "error {}", self.fmod.last_error());
            sound
        }

        /// Runs the audio for `ms` milliseconds the way a device would (10 ms at a time); returns the last block.
        fn run(&mut self, ms: u32) -> Vec<f32> {
            let mut block = vec![0.0; (OUT_RATE / 100 * 2) as usize];
            for _ in 0..ms / 10 {
                self.mixer.write_samples(&mut block);
            }
            block
        }

        /// The level of the left and right side once volume changes have settled.
        fn level(&mut self) -> (f32, f32) {
            self.run(20);
            let block = self.run(10);
            (block[0], block[1])
        }
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            for path in &self.files {
                let _ = std::fs::remove_file(path);
            }
        }
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

    #[test]
    fn needs_init_and_reports_errors() {
        let rate = SampleRate::new(OUT_RATE).unwrap();
        let channels = ChannelCount::new(2).unwrap();
        let (_mixer, handle) = Mixer::new(rate, channels, Arc::new(AtomicU32::new(1.0f32.to_bits())));
        let mut fmod = GmFmod::new(handle, rate, channels, true);
        assert_eq!(fmod.sound_add("missing.ogg", 0.0, 0.0), 0.0);
        assert_eq!(fmod.last_error(), f64::from(error::UNINITIALIZED));
        assert_eq!(fmod.init(100.0), 1.0);
        assert_eq!(fmod.init(100.0), 0.0);
        assert_eq!(fmod.last_error(), f64::from(error::INITIALIZED));
        assert_eq!(fmod.sound_add("no such file.ogg", 0.0, 1.0), 0.0);
        assert_eq!(fmod.last_error(), f64::from(error::FILE_NOTFOUND));
        assert_eq!(fmod.sound_play(12345.0, 0.0), 0.0);
        assert_eq!(fmod.last_error(), f64::from(error::INVALID_HANDLE));
        assert_eq!(fmod.group_set_volume(5.0, 1.0), 0.0);
        assert_eq!(fmod.last_error(), f64::from(error::INVALID_PARAM));
        assert_eq!(fmod.update(), 1.0);
        assert_eq!(fmod.last_error(), 0.0);
        assert_eq!(fmod.free(), 1.0);
        assert_eq!(fmod.update(), 0.0);
        assert_eq!(fmod.init(10.0), 1.0, "it can be started again after FMODfree");
    }

    #[test]
    fn one_shots_end_and_their_handles_go_bad() {
        let mut rig = Rig::new();
        let sound = rig.add("oneshot", 2, 4410, 16384, 0.0);
        assert_eq!(rig.fmod.sound_get_length(sound), 100.0);
        let inst = rig.fmod.sound_play(sound, 0.0);
        assert!(inst > 0.0 && inst != sound);
        assert_eq!(rig.fmod.instance_is_playing(inst), 1.0);
        assert_eq!(rig.fmod.instance_get_sound(inst), sound);
        let (left, right) = rig.level();
        assert!(close(left, 0.5) && close(right, 0.5), "{} {}", left, right);
        rig.run(100);
        assert_eq!(rig.fmod.instance_is_playing(inst), 0.0);
        assert_eq!(rig.fmod.last_error(), f64::from(error::INVALID_HANDLE));
        assert_eq!(rig.fmod.instance_stop(inst), 0.0);
        assert_eq!(rig.fmod.num_instances(), 0.0);

        // A paused start stays silent until unpaused
        let inst = rig.fmod.sound_play(sound, 1.0);
        assert_eq!(rig.level(), (0.0, 0.0));
        assert_eq!(rig.fmod.instance_is_playing(inst), 1.0, "paused instances count as playing");
        rig.fmod.instance_set_paused(inst, 0.0);
        assert!(close(rig.level().0, 0.5));
    }

    #[test]
    fn volumes_multiply_and_groups_apply_from_the_start() {
        let mut rig = Rig::new();
        let sound = rig.add("volume", 2, 44100 * 2, 16384, 0.0);
        rig.fmod.sound_set_max_volume(sound, 0.5);
        rig.fmod.sound_set_group(sound, 2.0);
        rig.fmod.group_set_volume(2.0, 0.5);
        let inst = rig.fmod.sound_play(sound, 0.0);
        assert!(close(rig.level().0, 0.125));
        rig.fmod.instance_set_volume(inst, 0.5);
        assert!(close(rig.level().0, 0.0625));
        assert!((rig.fmod.instance_get_volume(inst) - 0.5).abs() < 1e-9);
        rig.fmod.master_set_volume(0.5);
        assert!(close(rig.level().0, 0.03125));
        rig.fmod.group_set_paused(2.0, 1.0);
        assert_eq!(rig.level(), (0.0, 0.0));
        assert_eq!(rig.fmod.instance_get_paused(inst), 0.0, "a group pause leaves the instance's own setting");
        rig.fmod.group_set_paused(2.0, 0.0);
        rig.fmod.group_stop(1.0);
        assert_eq!(rig.fmod.instance_is_playing(inst), 1.0, "another group's stop leaves it alone");
        rig.fmod.group_stop(2.0);
        assert_eq!(rig.fmod.instance_is_playing(inst), 0.0);
        assert_eq!(rig.fmod.sound_set_group(sound, 0.0), 0.0, "sounds go in groups 1-4");
    }

    #[test]
    fn pan_follows_fmod_ex() {
        let mut rig = Rig::new();
        let mono = rig.add("mono", 1, 44100, 16384, 0.0);
        let inst = rig.fmod.sound_play(mono, 0.0);
        let (left, right) = rig.level();
        assert!(close(left, 0.5 * std::f32::consts::FRAC_1_SQRT_2) && close(left, right), "{} {}", left, right);
        rig.fmod.instance_set_pan(inst, -1.0);
        let (left, right) = rig.level();
        assert!(close(left, 0.5) && close(right, 0.0), "{} {}", left, right);
        rig.fmod.instance_stop(inst);

        let stereo = rig.add("stereo", 2, 44100, 16384, 0.0);
        let inst = rig.fmod.sound_play(stereo, 0.0);
        rig.fmod.instance_set_pan(inst, 0.5);
        let (left, right) = rig.level();
        assert!(close(left, 0.25) && close(right, 0.5), "{} {}", left, right);
        assert_eq!(rig.fmod.instance_set_pan(inst, 1.5), 0.0);
    }

    #[test]
    fn loops_stay_between_their_loop_points() {
        let mut rig = Rig::new();
        let sound = rig.add("loop", 2, 44100, 16384, 0.0); // 1 s
        assert_eq!(rig.fmod.sound_set_loop_points(sound, f64::INFINITY, f64::INFINITY), 0.0);
        assert_eq!(rig.fmod.sound_set_loop_points(sound, 0.5, 0.25), 0.0);
        assert_eq!(rig.fmod.sound_set_loop_points(sound, 0.25, 0.5), 1.0);
        let inst = rig.fmod.sound_loop(sound, 0.0);
        let played = rig.fmod.sound_play(sound, 0.0);
        for _ in 0..30 {
            rig.run(100);
            let pos = rig.fmod.instance_get_position(inst);
            assert!(pos <= 0.5 + 0.011, "{}", pos);
        }
        let pos = rig.fmod.instance_get_position(inst);
        assert!(pos >= 0.25 - 0.011, "{}", pos);
        assert_eq!(rig.fmod.instance_is_playing(played), 0.0, "FMODSoundPlay ignores the loop points");

        // Out of loops it plays on to the end
        rig.fmod.instance_set_loop_count(inst, 0.0);
        rig.run(800);
        assert_eq!(rig.fmod.instance_is_playing(inst), 0.0);

        // Positions are fractions of the length
        let inst = rig.fmod.sound_loop(sound, 0.0);
        rig.fmod.instance_set_position(inst, 0.75);
        assert!((rig.fmod.instance_get_position(inst) - 0.75).abs() < 0.011);
        assert_eq!(rig.fmod.instance_set_position(inst, 1.5), 0.0);
    }

    #[test]
    fn a_stream_plays_once_at_a_time_and_lets_go_of_its_file() {
        let mut rig = Rig::new();
        let music = rig.add("stream", 2, 44100, 16384, 1.0);
        let key = handle(music).unwrap();
        assert!(rig.fmod.sounds[&key].data.is_none(), "a stream isn't kept in memory until it plays");
        let first = rig.fmod.sound_loop(music, 0.0);
        assert!(rig.fmod.sounds[&key].data.is_some());
        let second = rig.fmod.sound_loop(music, 0.0);
        assert_eq!(rig.fmod.instance_is_playing(first), 0.0);
        assert_eq!(rig.fmod.instance_is_playing(second), 1.0);
        assert!(close(rig.level().0, 0.5), "only one instance plays");
        rig.fmod.instance_stop(second);
        rig.fmod.update();
        assert!(rig.fmod.sounds[&key].data.is_none());
        assert_eq!(rig.fmod.sound_is_streamed(music), 1.0);

        // Samples can play many times at once
        let effect = rig.add("effect", 2, 44100, 8192, 0.0);
        let a = rig.fmod.sound_play(effect, 0.0);
        let b = rig.fmod.sound_play(effect, 0.0);
        assert_eq!((rig.fmod.instance_is_playing(a), rig.fmod.instance_is_playing(b)), (1.0, 1.0));
        assert!(close(rig.level().0, 0.5));
    }

    #[test]
    fn effects_on_groups_and_instances() {
        let mut rig = Rig::new();
        let sound = rig.add("effects", 2, 44100 * 20, 16384, 0.0);
        rig.fmod.sound_set_group(sound, 2.0);
        let inst = rig.fmod.sound_play(sound, 0.0);
        // Distortion at a half makes 0.5 into 0.75
        assert_eq!(rig.fmod.group_add_effect(5.0, 8.0, false), 0.0);
        assert_eq!(rig.fmod.group_add_effect(1.0, 14.0, false), 0.0, "plug-ins aren't supported");
        let other = rig.fmod.group_add_effect(1.0, 8.0, false);
        assert!(close(rig.level().0, 0.5), "another group's effect leaves it alone");
        let group = rig.fmod.group_add_effect(2.0, 8.0, false);
        assert!(group > 0.0 && other > 0.0 && group != other);
        assert!(close(rig.level().0, 0.75));
        rig.fmod.effect_set_bypass(group, 1.0);
        assert_eq!(rig.fmod.effect_get_bypass(group), 1.0);
        assert!(close(rig.level().0, 0.5));
        rig.fmod.effect_set_bypass(group, 0.0);
        rig.fmod.effect_set_active(group, 0.0);
        assert_eq!((rig.level(), rig.fmod.effect_get_active(group)), ((0.0, 0.0), 0.0));
        rig.fmod.effect_set_active(group, 1.0);
        // After it comes the master group's: 0.75 becomes 0.9, and the instance's own one comes first
        let master = rig.fmod.group_add_effect(0.0, 8.0, false);
        assert!(close(rig.level().0, 0.75 * 3.0 / 2.5));
        assert_eq!((rig.fmod.effect_free(master), rig.fmod.effect_free(master)), (1.0, 0.0));
        assert_eq!(rig.fmod.last_error(), f64::from(error::INVALID_HANDLE));
        assert_eq!(rig.fmod.effect_free(group), 1.0);
        let own = rig.fmod.instance_add_effect(inst, 8.0, false);
        assert!(close(rig.level().0, 0.75));

        // Parameters
        assert_eq!((rig.fmod.effect_num_params(own), rig.fmod.effect_get_param(own, 0.0)), (1.0, 0.5));
        assert_eq!((rig.fmod.effect_param_limit(own, 0.0, false), rig.fmod.effect_param_limit(own, 0.0, true)), (0.0, 1.0));
        assert_eq!((rig.fmod.effect_set_param(own, 0.0, 0.0), rig.fmod.effect_set_param(own, 1.0, 0.0)), (1.0, 0.0));
        assert!(close(rig.level().0, 0.5));

        // The numbers after 12 depend on FMOD's version
        for (number, old, params) in [(17.0, false, 14.0), (18.0, true, 14.0), (13.0, true, 6.0), (17.0, true, 4.0)] {
            let effect = rig.fmod.group_add_effect(4.0, number, old);
            assert_eq!(rig.fmod.effect_num_params(effect), params);
        }

        // An effect's handle stays good after its instance has gone, but not after FMODfree
        rig.fmod.instance_stop(inst);
        assert_eq!(rig.fmod.instance_add_effect(inst, 8.0, false), 0.0);
        assert_eq!(rig.fmod.effect_get_active(own), 1.0);
        rig.fmod.free();
        rig.fmod.init(10.0);
        assert_eq!((rig.fmod.effect_free(own), rig.fmod.effect_free(other)), (0.0, 0.0));
    }

    #[test]
    fn echoes_go_on_after_the_sound() {
        let mut rig = Rig::new();
        let sound = rig.add("echo", 2, 441, 16384, 0.0);
        rig.fmod.sound_set_group(sound, 3.0);
        let echo = rig.fmod.group_add_effect(3.0, 6.0, false);
        rig.fmod.effect_set_param(echo, 0.0, 200.0);
        let inst = rig.fmod.sound_play(sound, 0.0);
        rig.run(100);
        assert_eq!(rig.fmod.instance_is_playing(inst), 0.0);
        let peak = |rig: &mut Rig| (0..10).fold(0f32, |m, _| rig.run(10).iter().fold(m, |m, s| m.max(s.abs())));
        assert_eq!(peak(&mut rig), 0.0);
        assert!(close(peak(&mut rig), 0.5));
        assert_eq!(peak(&mut rig), 0.0);
        assert!(close(peak(&mut rig), 0.25));
        rig.fmod.effect_free(echo);
        rig.run(100);
        assert_eq!(peak(&mut rig), 0.0);
    }

    #[test]
    fn effects_on_sounds() {
        let mut rig = Rig::new();
        let sound = rig.add("sound-effects", 2, 44100, 16384, 0.0);
        let before = rig.fmod.sound_play(sound, 0.0);
        assert_eq!(rig.fmod.sound_add_effect(sound, 8.0, 10.0, true), 0.0);
        assert_eq!(rig.fmod.sound_add_effect(sound, 8.0, 0.0, true), 1.0);
        assert!(close(rig.level().0, 0.5));
        rig.fmod.instance_stop(before);
        rig.fmod.sound_play(sound, 0.0);
        assert!(close(rig.level().0, 0.75));
        rig.fmod.all_stop();
        rig.fmod.sound_add_effect(sound, 8.0, 3.0, true);
        rig.fmod.sound_play(sound, 0.0);
        assert!(close(rig.level().0, 0.9));
        rig.fmod.all_stop();
        // se_gargle and se_compressor, which does nothing
        rig.fmod.sound_set_effects(sound, 40.0);
        rig.fmod.sound_play(sound, 0.0);
        assert!(close(rig.level().0, 0.75));
        rig.fmod.all_stop();
        rig.fmod.sound_set_effects(sound, 0.0);
        rig.fmod.sound_play(sound, 0.0);
        assert!(close(rig.level().0, 0.5));
    }

    #[test]
    fn encrypted_files() {
        let mut rig = Rig::new();
        let plain = write_wav("plain", 2, 44100, 16384);
        let secret = plain.replace("plain", "secret");
        rig.files.extend([plain.clone(), secret.clone()]);
        assert_eq!(GmFmod::encrypt_file("no such file", &secret, b"key"), 0.0);
        assert_eq!(GmFmod::encrypt_file(&plain, &secret, b"key"), 1.0);
        let (original, encrypted) = (std::fs::read(&plain).unwrap(), std::fs::read(&secret).unwrap());
        assert_eq!(encrypted.len(), original.len() + 53);
        assert_eq!(&encrypted[original.len() + 1..], b"A62F2225BF70BFACCBC7F1EF2A397836717377DEFMODSIMPLEPW");
        assert_eq!(decrypt(encrypted, b"key"), original);
        assert_eq!(rig.fmod.sound_add(&secret, 0.0, 1.0), 0.0);
        assert_eq!(rig.fmod.last_error(), f64::from(error::FORMAT));
        rig.fmod.set_password(b"key");
        let sound = rig.fmod.sound_add(&secret, 0.0, 1.0);
        assert!(sound > 0.0 && rig.fmod.sound_add(&plain, 0.0, 1.0) > 0.0);
        // A stream is read again when it plays, with the password that it was added with
        rig.fmod.set_password(b"");
        rig.fmod.sound_play(sound, 0.0);
        assert!(close(rig.level().0, 0.5));
        for file in [&b""[..], b"FMODSIMPLEPW", &[b'A'; 52]] {
            assert_eq!(decrypt(file.to_vec(), b"key"), file);
        }
    }

    #[test]
    fn songs() {
        use super::super::dll_audio::tracker::tests::amiga;
        let mut rig = Rig::new();
        // Two patterns of 64 rows (7.68 s each), of which the second one is repeated
        let note = [0x01, 0xAC, 0x10, 0x00];
        let path = std::env::temp_dir().join(format!("gm8-gmfmod-test-{}.mod", std::process::id()));
        std::fs::write(&path, amiga(&[0, 1], 1, &[(0, 0, 0, note), (1, 0, 1, note)])).unwrap();
        let path = path.to_string_lossy().into_owned();
        rig.files.push(path.clone());
        let song = rig.fmod.sound_add(&path, 0.0, 1.0);
        assert_eq!((rig.fmod.sound_get_length(song), rig.fmod.sound_get_num_channels(song)), (15360.0, 2.0));
        assert_eq!(rig.fmod.sound_get_music_num_channels(song), 4.0);
        assert_eq!(rig.fmod.sound_get_music_channel_volume(song, 0.0), 1.0);
        let inst = rig.fmod.sound_loop(song, 0.0);
        rig.fmod.instance_set_position(inst, 0.99);
        rig.run(400);
        let position = rig.fmod.instance_get_position(inst);
        assert!(position > 0.5 && position < 0.53, "{}", position);
        let peak = |rig: &mut Rig| rig.run(10).iter().fold(0f32, |m, s| m.max(s.abs()));
        assert!(peak(&mut rig) > 0.05);
        for channel in 0..2 {
            assert_eq!(rig.fmod.sound_set_music_channel_volume(song, channel.into(), 0.0), 1.0);
        }
        rig.run(200);
        assert_eq!(peak(&mut rig), 0.0);
        // The volumes stay when nothing plays it any more
        rig.fmod.instance_stop(inst);
        rig.fmod.update();
        assert_eq!(rig.fmod.sound_get_music_channel_volume(song, 1.0), 0.0);
        assert_eq!(rig.fmod.sound_set_music_channel_volume(song, 4.0, 1.0), 0.0);
        let sound = rig.add("not-a-song", 2, 441, 16384, 0.0);
        assert_eq!((rig.fmod.sound_get_music_num_channels(sound), rig.fmod.last_error()), (0.0, error::FORMAT.into()));
    }

    #[test]
    fn busy_channels_are_taken_over_oldest_first() {
        let mut rig = Rig::new();
        rig.fmod.free();
        rig.fmod.init(2.0);
        let sound = rig.add("busy", 2, 44100, 1000, 0.0);
        let a = rig.fmod.sound_play(sound, 0.0);
        let b = rig.fmod.sound_play(sound, 0.0);
        let c = rig.fmod.sound_play(sound, 0.0);
        assert_eq!(
            (rig.fmod.instance_is_playing(a), rig.fmod.instance_is_playing(b), rig.fmod.instance_is_playing(c)),
            (0.0, 1.0, 1.0)
        );
        assert_eq!(rig.fmod.sound_free(sound), 1.0);
        assert_eq!(rig.fmod.instance_is_playing(c), 0.0, "freeing a sound stops it");
    }
}
