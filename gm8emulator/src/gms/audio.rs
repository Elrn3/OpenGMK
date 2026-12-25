//! GameMaker: Studio's audio (IWannaOpen).
//!
//! Sounds are in the data file, or (streamed ones) files next to the game; audio_create_stream adds music files as
//! more sounds. Each audio_play_sound plays one as a voice in OpenGMK's mixer, as the audio DLL re-implementations do
//! (see game/audio/dll_audio), and gets an ID of its own, so the game can change or stop that one playing sound or
//! every playing sound of a kind. A sound's volume is its own volume (from the data file) times its gain, its audio
//! group's gain (audio_group_set_gain) and the playing sound's gain (audio_sound_gain; all three can fade over time)
//! times the master gain. Sounds of audio groups other than the default one are in files of their own
//! ("audiogroup1.dat" and so on, next to the data file), read when one of their sounds is first needed.
//! Fades move on with the game's frames, so they keep to the game's speed and stop while it's paused.

use crate::game::audio::dll_audio::{decode::SoundData, read_file, voice::VoiceShared, Output};
use gmsdata::{sound_flags, GmsData};
use std::{
    collections::{BTreeMap, HashMap},
    ops::Range,
    sync::Arc,
};

/// The IDs of playing sounds start here, above any sound's index
const FIRST_INSTANCE: i32 = 100_000;
/// Streams are numbered from here, above the IDs playing sounds will get
const FIRST_STREAM: i32 = 0x4000_0000;

/// A gain that can be moving to another over a time
#[derive(Clone, Copy, Debug)]
struct Fade {
    from: f32,
    to: f32,
    /// Milliseconds
    elapsed: f64,
    length: f64,
}

impl Fade {
    fn constant(gain: f32) -> Self {
        Self { from: gain, to: gain, elapsed: 0.0, length: 0.0 }
    }

    fn value(&self) -> f32 {
        if self.elapsed >= self.length {
            self.to
        } else {
            self.from + (self.to - self.from) * (self.elapsed / self.length) as f32
        }
    }

    /// Starts moving from where it is now to `to`, taking `ms` milliseconds
    fn start(&mut self, to: f32, ms: f64) {
        *self = Self { from: self.value(), to, elapsed: 0.0, length: ms.max(0.0) };
    }

    /// Moves on; returns whether it's still moving
    fn advance(&mut self, ms: f64) -> bool {
        let moving = self.elapsed < self.length;
        self.elapsed = (self.elapsed + ms).min(self.length);
        moving
    }
}

struct Sound {
    name: String,
    /// None if it couldn't be read: it then plays as silence
    data: Option<SoundData>,
    /// The sound's own volume
    volume: f32,
    gain: Fade,
    pitch: f32,
    /// Where playing starts, in seconds (audio_sound_set_track_position on the sound)
    start: f64,
    /// Made by audio_create_stream
    stream: bool,
    /// Its audio group (streams are in the default one, 0)
    group: i32,
}

impl Sound {
    fn seconds(&self) -> f64 {
        self.data.as_ref().map_or(0.0, |d| d.total_frames() as f64 / f64::from(d.sample_rate().max(1)))
    }
}

struct Playing {
    sound: i32,
    gain: Fade,
    pitch: f32,
    looping: bool,
    paused: bool,
    voice: Option<(u64, Arc<VoiceShared>)>,
    /// Where it is in the sound, in seconds; only kept for sounds that aren't heard (no voice), to tell when they end
    position: f64,
}

pub struct Audio {
    output: Output,
    master: f32,
    sounds: HashMap<i32, Sound>,
    playing: BTreeMap<i32, Playing>,
    next_instance: i32,
    next_stream: i32,
    /// The sounds of each audio group's file and where each is in it, read when first needed (None if it can't be)
    groups: HashMap<i32, Option<(Vec<u8>, Vec<Range<usize>>)>>,
    /// Gains set with audio_group_set_gain
    group_gains: HashMap<i32, Fade>,
}

/// What an ID given to an audio function stands for
#[derive(Clone, Copy, PartialEq)]
enum Target {
    /// One playing sound
    Instance(i32),
    /// Every playing sound of a sound (or stream)
    Sound(i32),
}

impl Audio {
    pub fn new(output: Output) -> Self {
        Self {
            output,
            master: 1.0,
            sounds: HashMap::new(),
            playing: BTreeMap::new(),
            next_instance: FIRST_INSTANCE,
            next_stream: FIRST_STREAM,
            groups: HashMap::new(),
            group_gains: HashMap::new(),
        }
    }

    fn target(id: i32) -> Target {
        if (FIRST_INSTANCE..FIRST_STREAM).contains(&id) { Target::Instance(id) } else { Target::Sound(id) }
    }

    /// The playing sounds an ID stands for
    fn instances(&self, id: i32) -> Vec<i32> {
        match Self::target(id) {
            Target::Instance(i) => self.playing.contains_key(&i).then_some(i).into_iter().collect(),
            Target::Sound(s) => self.playing.iter().filter(|(_, p)| p.sound == s).map(|(&i, _)| i).collect(),
        }
    }

    /// The bytes of sound number `audio` in an audio group's file, reading the file the first time
    fn group_audio(&mut self, group: i32, audio: usize) -> Option<Vec<u8>> {
        let file = self.groups.entry(group).or_insert_with(|| {
            let name = format!("audiogroup{}.dat", group);
            let raw = read_file(&name);
            let sounds = raw.as_deref().map(gmsdata::audio_group);
            match (raw, sounds) {
                (Some(raw), Some(Ok(sounds))) => Some((raw, sounds)),
                (Some(_), Some(Err(e))) => {
                    eprintln!("[gms] can't read {}: {}", name, e);
                    None
                },
                _ => {
                    eprintln!("[gms] there's no {}", name);
                    None
                },
            }
        });
        let (raw, sounds) = file.as_ref()?;
        sounds.get(audio).map(|range| raw[range.clone()].to_vec())
    }

    /// The gain of an audio group as it is now
    fn group_gain(&self, group: i32) -> f32 {
        self.group_gains.get(&group).map_or(1.0, Fade::value)
    }

    /// audio_group_set_gain: every sound of the group, playing or not, gets louder or quieter over `ms` milliseconds
    pub fn set_group_gain(&mut self, group: i32, gain: f32, ms: f64) {
        log(|| format!("gain of audio group {} to {} over {} ms", group, gain, ms));
        self.group_gains.entry(group).or_insert(Fade::constant(1.0)).start(clamp_gain(gain), ms);
        self.update_voices();
    }

    /// The sound with this index, read from the game's data the first time
    fn sound(&mut self, data: &GmsData, index: i32) -> Option<&mut Sound> {
        if !self.sounds.contains_key(&index) {
            let entry = usize::try_from(index).ok().and_then(|i| data.sounds.get(i)).and_then(Option::as_ref)?;
            // In the data (or its audio group's file) as a WAV, or compressed (Ogg Vorbis) but not streamed
            let bytes = if entry.flags & (sound_flags::EMBEDDED | sound_flags::COMPRESSED) != 0 {
                let audio = usize::try_from(entry.audio).ok();
                if entry.group != 0 {
                    audio.and_then(|a| self.group_audio(entry.group, a))
                } else {
                    audio.and_then(|a| data.audio_data(a)).map(<[u8]>::to_vec)
                }
            } else {
                // A streamed sound: a file in the game's folder
                read_file(&entry.file)
            };
            let sound_data = bytes.and_then(SoundData::new);
            if sound_data.is_none() {
                eprintln!("[gms] can't play sound {}", entry.name);
            }
            let pitch = if entry.pitch > 0.0 { entry.pitch } else { 1.0 };
            self.sounds.insert(
                index,
                Sound {
                    name: entry.name.clone(),
                    data: sound_data,
                    volume: entry.volume,
                    gain: Fade::constant(1.0),
                    pitch,
                    start: 0.0,
                    stream: false,
                    group: entry.group,
                },
            );
        }
        self.sounds.get_mut(&index)
    }

    pub fn create_stream(&mut self, file: &str) -> i32 {
        let data = read_file(file).and_then(SoundData::new);
        if data.is_none() {
            eprintln!("[gms] can't play {}", file);
        }
        let id = self.next_stream;
        self.next_stream += 1;
        let sound =
            Sound {
            name: file.into(),
            data,
            volume: 1.0,
            gain: Fade::constant(1.0),
            pitch: 1.0,
            start: 0.0,
            stream: true,
            group: 0,
        };
        self.sounds.insert(id, sound);
        log(|| format!("stream {} is {}", id, file));
        id
    }

    pub fn destroy_stream(&mut self, id: i32) -> bool {
        if self.sounds.get(&id).map_or(false, |s| s.stream) {
            self.stop(id);
            self.sounds.remove(&id);
            true
        } else {
            false
        }
    }

    /// 1 for a stream, 0 for another sound, -1 for neither
    pub fn kind(&mut self, data: &GmsData, id: i32) -> i32 {
        match Self::target(id) {
            Target::Instance(i) => match self.playing.get(&i).map(|p| p.sound) {
                Some(sound) => self.kind(data, sound),
                None => -1,
            },
            Target::Sound(s) => match self.sound(data, s) {
                Some(sound) => i32::from(sound.stream),
                None => -1,
            },
        }
    }

    pub fn exists(&mut self, data: &GmsData, id: i32) -> bool {
        Self::target(id) == Target::Sound(id) && self.sound(data, id).is_some()
    }

    /// Starts playing a sound and returns the ID of the playing sound, or -1 if there's no such sound
    pub fn play(&mut self, data: &GmsData, index: i32, looping: bool) -> i32 {
        let master = self.master;
        let Some(group) = self.sound(data, index).map(|s| s.group) else { return -1 };
        let group_gain = self.group_gain(group);
        let Some(sound) = self.sounds.get(&index) else { return -1 };
        let gain = sound.volume * sound.gain.value() * group_gain * master;
        let (start, pitch, sound_data) = (sound.start, sound.pitch, sound.data.clone());
        let voice = sound_data.as_ref().and_then(|d| {
            let position = (start * f64::from(d.sample_rate())) as u64;
            let freq = (d.sample_rate() as f32 * pitch).round().max(1.0) as u32;
            let shared = Arc::new(VoiceShared::new((gain, gain), freq, position));
            shared.set_loop_count(if looping { -1 } else { 0 });
            self.output.start(d.decoder(), d.channels(), shared.clone()).map(|id| (id, shared))
        });
        let id = self.next_instance;
        self.next_instance = if self.next_instance + 1 >= FIRST_STREAM { FIRST_INSTANCE } else { self.next_instance + 1 };
        log(|| {
            let name = self.sounds.get(&index).map_or("?", |s| s.name.as_str());
            format!("play {} as {}{}{}", name, id, if looping { ", looping" } else { "" }, if voice.is_none() { " (not heard)" } else { "" })
        });
        self.playing.insert(
            id,
            Playing { sound: index, gain: Fade::constant(1.0), pitch: 1.0, looping, paused: false, voice, position: start },
        );
        id
    }

    pub fn stop(&mut self, id: i32) {
        log(|| format!("stop {}", id));
        for i in self.instances(id) {
            if let Some((voice, _)) = self.playing.remove(&i).and_then(|p| p.voice) {
                self.output.stop(voice);
            }
        }
    }

    pub fn stop_all(&mut self) {
        log(|| format!("stop all ({} playing)", self.playing.len()));
        for (_, playing) in std::mem::take(&mut self.playing) {
            if let Some((voice, _)) = playing.voice {
                self.output.stop(voice);
            }
        }
    }

    pub fn set_paused(&mut self, id: i32, paused: bool) {
        log(|| format!("{} {}", if paused { "pause" } else { "resume" }, id));
        for i in self.instances(id) {
            if let Some(playing) = self.playing.get_mut(&i) {
                playing.paused = paused;
                if let Some((_, voice)) = &playing.voice {
                    voice.set_paused(paused);
                }
            }
        }
    }

    pub fn set_all_paused(&mut self, paused: bool) {
        let ids: Vec<i32> = self.playing.keys().copied().collect();
        for id in ids {
            self.set_paused(id, paused);
        }
    }

    /// Whether it's playing (or paused)
    pub fn is_playing(&self, id: i32) -> bool {
        !self.instances(id).is_empty()
    }

    pub fn is_paused(&self, id: i32) -> bool {
        self.instances(id).iter().any(|i| self.playing.get(i).map_or(false, |p| p.paused))
    }

    pub fn set_gain(&mut self, data: &GmsData, id: i32, gain: f32, ms: f64) {
        log(|| format!("gain of {} to {} over {} ms", id, gain, ms));
        // GameMaker: Studio 1.4 keeps gains between 0 and 1. Heavenly Host sets its music's gain back to its volume
        // setting, a percentage (100), after an item's jingle, and the music plays at its normal volume on Windows.
        let gain = clamp_gain(gain);
        match Self::target(id) {
            Target::Instance(i) => {
                if let Some(playing) = self.playing.get_mut(&i) {
                    playing.gain.start(gain, ms);
                }
            },
            Target::Sound(s) => {
                if let Some(sound) = self.sound(data, s) {
                    sound.gain.start(gain, ms);
                }
            },
        }
        self.update_voices();
    }

    pub fn gain(&mut self, data: &GmsData, id: i32) -> f32 {
        match Self::target(id) {
            Target::Instance(i) => self.playing.get(&i).map_or(0.0, |p| p.gain.value()),
            Target::Sound(s) => self.sound(data, s).map_or(0.0, |s| s.gain.value()),
        }
    }

    pub fn set_master_gain(&mut self, gain: f32) {
        if (gain - self.master).abs() > 1e-6 {
            log(|| format!("master gain to {}", gain));
        }
        // Only sounds' own gains are known to stop at 1, so the overall one is left as it was asked for
        self.master = if gain > 0.0 { gain } else { 0.0 };
        self.update_voices();
    }

    pub fn set_pitch(&mut self, data: &GmsData, id: i32, pitch: f32) {
        let pitch = pitch.max(0.0);
        match Self::target(id) {
            Target::Instance(i) => {
                if let Some(playing) = self.playing.get_mut(&i) {
                    playing.pitch = pitch;
                }
            },
            Target::Sound(s) => {
                if let Some(sound) = self.sound(data, s) {
                    sound.pitch = pitch;
                }
            },
        }
        self.update_voices();
    }

    pub fn pitch(&mut self, data: &GmsData, id: i32) -> f32 {
        match Self::target(id) {
            Target::Instance(i) => self.playing.get(&i).map_or(1.0, |p| p.pitch),
            Target::Sound(s) => self.sound(data, s).map_or(1.0, |s| s.pitch),
        }
    }

    /// Moves a playing sound to a time in seconds; for a sound, sets where it starts playing from next time
    pub fn set_position(&mut self, data: &GmsData, id: i32, seconds: f64) {
        let seconds = seconds.max(0.0);
        match Self::target(id) {
            Target::Instance(i) => {
                let rate = self.playing.get(&i).and_then(|p| self.sounds.get(&p.sound)).and_then(|s| s.data.as_ref());
                let rate = rate.map_or(1, |d| d.sample_rate());
                if let Some(playing) = self.playing.get_mut(&i) {
                    playing.position = seconds;
                    if let Some((_, voice)) = &playing.voice {
                        voice.seek((seconds * f64::from(rate)) as u64);
                    }
                }
            },
            Target::Sound(s) => {
                if let Some(sound) = self.sound(data, s) {
                    sound.start = seconds;
                }
            },
        }
    }

    pub fn position(&mut self, data: &GmsData, id: i32) -> f64 {
        match Self::target(id) {
            Target::Instance(i) => {
                let Some(playing) = self.playing.get(&i) else { return 0.0 };
                let rate = self.sounds.get(&playing.sound).and_then(|s| s.data.as_ref()).map_or(1, |d| d.sample_rate());
                match &playing.voice {
                    Some((_, voice)) => voice.position() as f64 / f64::from(rate.max(1)),
                    None => playing.position,
                }
            },
            Target::Sound(s) => self.sound(data, s).map_or(0.0, |s| s.start),
        }
    }

    pub fn length(&mut self, data: &GmsData, id: i32) -> f64 {
        let sound = match Self::target(id) {
            Target::Instance(i) => match self.playing.get(&i) {
                Some(p) => p.sound,
                None => return 0.0,
            },
            Target::Sound(s) => s,
        };
        self.sound(data, sound).map_or(0.0, |s| s.seconds())
    }

    /// Moves fades on by a frame of `ms` milliseconds, and forgets sounds that have finished
    pub fn frame(&mut self, ms: f64) {
        let mut changed = false;
        for sound in self.sounds.values_mut() {
            changed |= sound.gain.advance(ms);
        }
        for gain in self.group_gains.values_mut() {
            changed |= gain.advance(ms);
        }
        let sounds = &self.sounds;
        self.playing.retain(|_, playing| {
            if playing.paused {
                return true
            }
            changed |= playing.gain.advance(ms);
            match &playing.voice {
                Some((_, voice)) => !voice.finished(),
                None => {
                    // Not heard (no audio output, or the sound couldn't be read): ends when it would have
                    let sound = sounds.get(&playing.sound);
                    let length = sound.map_or(0.0, Sound::seconds);
                    playing.position += ms / 1000.0 * f64::from(playing.pitch * sound.map_or(1.0, |s| s.pitch));
                    playing.looping && length > 0.0 || playing.position < length
                },
            }
        });
        if changed {
            self.update_voices();
        }
    }

    /// Gives every voice its volume and speed as they are now
    fn update_voices(&self) {
        for playing in self.playing.values() {
            if let (Some((_, voice)), Some(sound)) = (&playing.voice, self.sounds.get(&playing.sound)) {
                let gain =
                    sound.volume * sound.gain.value() * self.group_gain(sound.group) * playing.gain.value() * self.master;
                voice.set_gains((gain, gain));
                if let Some(data) = &sound.data {
                    let freq = (data.sample_rate() as f32 * sound.pitch * playing.pitch).round().max(1.0) as u32;
                    voice.set_freq(freq);
                }
            }
        }
    }
}

/// A gain as GameMaker: Studio 1.4 keeps it: between 0 and 1 (anything that isn't a number is silent)
fn clamp_gain(gain: f32) -> f32 {
    if gain > 0.0 { gain.min(1.0) } else { 0.0 }
}

/// Logs what the game does with sounds, when asked to (GM8DEV_LOG_AUDIO, see devtest.rs)
fn log(message: impl FnOnce() -> String) {
    if crate::devtest::log_audio_calls() {
        eprintln!("[gms audio] {}", message());
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        self.stop_all();
    }
}

#[cfg(test)]
mod tests {
    use super::{clamp_gain, Fade};

    #[test]
    fn gains_stay_between_0_and_1() {
        assert_eq!(clamp_gain(100.0), 1.0);
        assert_eq!(clamp_gain(0.84), 0.84);
        assert_eq!(clamp_gain(-1.0), 0.0);
        assert_eq!(clamp_gain(f32::NAN), 0.0);
    }

    #[test]
    fn fades() {
        let mut fade = Fade::constant(1.0);
        fade.start(0.0, 1000.0);
        assert_eq!(fade.value(), 1.0);
        assert!(fade.advance(250.0));
        assert!((fade.value() - 0.75).abs() < 1e-6);
        // Changing direction halfway starts from where it is
        fade.start(1.0, 500.0);
        assert!((fade.value() - 0.75).abs() < 1e-6);
        fade.advance(250.0);
        assert!((fade.value() - 0.875).abs() < 1e-6);
        fade.advance(1000.0);
        assert_eq!(fade.value(), 1.0);
        assert!(!fade.advance(16.0));
        // No time: straight there
        fade.start(0.25, 0.0);
        assert_eq!(fade.value(), 0.25);
    }
}
