//! Re-implementation of supersound.dll ("Super Sound System"), a DirectSound OGG/WAV player that many GameMaker 8
//! fangames use for their music. Local patch for the Android port, where the Windows DLL can't run.
//!
//! Behaviour was matched by calling the real DLL from a test program (notes in the Android port's
//! docs/supersound-notes.md):
//! - every argument and return value is a string; numbers are read the way C's `atoi` reads them
//! - a handle is a number (the real DLL gives out pointers); a file that can't be loaded gives "No"
//! - SS_PlaySound and SS_LoopSound always start from the beginning and return "0"; SS_StopSound rewinds
//! - SS_PauseSound keeps the position and returns "1" (also for a stopped sound, which then counts as paused),
//!   or "0" if already paused; SS_ResumeSound only acts on a paused sound ("1"), a stopped one plays once from 0
//! - while paused, "playing" and "looping" read "0" and setting the position does nothing
//! - positions and lengths are bytes of 16-bit PCM for OGG; a sound loaded with stream "1" reports its
//!   65536-byte streaming buffer instead, and reads as looping whenever it plays
//! - volume and pan are DirectSound hundredths of a decibel (-10000..0, -10000..10000), frequency is in Hz
//!   (100..=200000 accepted, 0 means the file's own rate)
//! - an unknown handle reads "-1" for playing, looping, position and frequency, "0" for paused and pan

use super::{
    dll_audio::{decode::SoundData, read_file, voice::VoiceShared, Output},
    mixer::MixerHandle,
};
use std::{collections::HashMap, sync::Arc};
use udon::source::{ChannelCount, SampleRate};

/// What GetSoundLength reports for a streamed sound, and the size positions wrap at (the DLL's streaming buffer).
const STREAM_BUFFER: u64 = 65536;
const MIN_FREQ: i64 = 100;
const MAX_FREQ: i64 = 200000;
/// Handles look like the real DLL's (8-digit pointers) and stay within a C `int`.
const FIRST_HANDLE: i64 = 0x0100_0000;
const HANDLE_STEP: i64 = 0x40;

/// Reads a number the way the DLL does (C `atoi`): leading whitespace, an optional sign, then digits up to the first
/// non-digit. Anything else gives 0, and the result is limited to the range of a C `int`.
pub fn atoi(bytes: &[u8]) -> i64 {
    let mut rest = bytes;
    while let [b' ' | b'\t' | b'\n' | b'\r' | 0x0B | 0x0C, tail @ ..] = rest {
        rest = tail;
    }
    let negative = matches!(rest.first(), Some(b'-'));
    if matches!(rest.first(), Some(b'-' | b'+')) {
        rest = &rest[1..];
    }
    let mut value: i64 = 0;
    for &digit in rest.iter().take_while(|b| b.is_ascii_digit()) {
        value = (value * 10 + i64::from(digit - b'0')).min(1 << 32);
    }
    let value = if negative { -value } else { value };
    value.clamp(i32::MIN.into(), i32::MAX.into())
}

/// DirectSound attenuation (hundredths of a decibel) as a linear gain; -10000 and below is silence.
fn db_gain(hundredths: i32) -> f32 {
    if hundredths <= -10000 { 0.0 } else { 10f32.powf(hundredths as f32 / 2000.0) }
}

struct Sound {
    data: SoundData,
    streamed: bool,
    volume: i32,
    pan: i32,
    /// 0 means the file's own rate
    freq: u32,
    /// Started and not stopped or finished. Stays set while paused.
    playing: bool,
    paused: bool,
    looping: bool,
    /// The position when no voice is running (stopped, or paused)
    position: u64,
    voice: Option<(u64, Arc<VoiceShared>)>,
}

impl Sound {
    /// Notices a one-shot sound that has played to its end.
    fn refresh(&mut self) {
        if self.voice.as_ref().map_or(false, |(_, voice)| voice.finished()) {
            self.voice = None;
            self.playing = false;
            self.paused = false;
            self.looping = false;
            self.position = 0;
        }
    }

    fn gains(&self) -> (f32, f32) {
        let volume = db_gain(self.volume);
        // A positive pan turns the left side down, a negative one the right side
        let left = if self.pan > 0 { db_gain(-self.pan) } else { 1.0 };
        let right = if self.pan < 0 { db_gain(self.pan) } else { 1.0 };
        (volume * left, volume * right)
    }

    fn freq(&self) -> u32 {
        if self.freq == 0 { self.data.sample_rate() } else { self.freq }
    }

    fn update_voice(&self) {
        if let Some((_, voice)) = &self.voice {
            voice.set_gains(self.gains());
            voice.set_freq(self.freq());
        }
    }

    /// Position in frames.
    fn position(&self) -> u64 {
        match &self.voice {
            Some((_, voice)) if !self.paused => voice.position(),
            _ => self.position,
        }
    }

    fn length_bytes(&self) -> u64 {
        if self.streamed { STREAM_BUFFER } else { self.data.total_frames() * self.data.block_align() }
    }
}

/// Starts playing `sound` from the beginning.
fn start(output: &Output, sound: &mut Sound) {
    stop(output, sound);
    let shared = Arc::new(VoiceShared::new(sound.gains(), sound.freq(), 0));
    shared.set_loop_count(if sound.looping { -1 } else { 0 });
    if let Some(id) = output.start(sound.data.decoder(), sound.data.channels(), shared.clone()) {
        sound.voice = Some((id, shared));
    }
}

fn stop(output: &Output, sound: &mut Sound) {
    if let Some((id, _)) = sound.voice.take() {
        output.stop(id);
    }
}

pub struct SuperSound {
    sounds: HashMap<i64, Sound>,
    next_handle: i64,
    output: Output,
}

impl SuperSound {
    /// `enabled`: whether sounds are actually played (they're still tracked if not).
    pub fn new(mixer: MixerHandle, rate: SampleRate, channels: ChannelCount, enabled: bool) -> Self {
        Self {
            sounds: HashMap::new(),
            next_handle: FIRST_HANDLE,
            output: Output::new(mixer, rate, channels, enabled),
        }
    }

    /// Runs `f` on a loaded sound, or returns `None` for an unknown handle.
    fn with<R>(&mut self, handle: i64, f: impl FnOnce(&mut Sound, &mut Output) -> R) -> Option<R> {
        let sound = self.sounds.get_mut(&handle)?;
        sound.refresh();
        Some(f(sound, &mut self.output))
    }

    pub fn init(&mut self) -> &'static str {
        "Yes"
    }

    /// Stops and frees every sound.
    pub fn unload(&mut self) -> &'static str {
        for (_, mut sound) in self.sounds.drain() {
            stop(&self.output, &mut sound);
        }
        "1"
    }

    pub fn load(&mut self, path: &str, stream: bool) -> String {
        // The real DLL only reads OGG and WAV
        let data = read_file(path)
            .and_then(SoundData::new)
            .filter(|d| !matches!(d, SoundData::Mp3(_) | SoundData::Midi(_)));
        let Some(data) = data else {
            eprintln!("supersound: couldn't load {}", path);
            return "No".into()
        };
        let handle = self.next_handle;
        self.next_handle += HANDLE_STEP;
        self.sounds.insert(handle, Sound {
            data,
            streamed: stream,
            volume: 0,
            pan: 0,
            freq: 0,
            playing: false,
            paused: false,
            looping: false,
            position: 0,
            voice: None,
        });
        handle.to_string()
    }

    pub fn free(&mut self, handle: i64) -> &'static str {
        if let Some(mut sound) = self.sounds.remove(&handle) {
            stop(&self.output, &mut sound);
        }
        "0"
    }

    /// SS_PlaySound (`looping` false) and SS_LoopSound (`looping` true).
    pub fn play(&mut self, handle: i64, looping: bool) -> &'static str {
        self.with(handle, |sound, output| {
            sound.playing = true;
            sound.paused = false;
            sound.looping = looping;
            sound.position = 0;
            start(output, sound);
        });
        "0"
    }

    pub fn stop(&mut self, handle: i64) -> &'static str {
        self.with(handle, |sound, output| {
            stop(output, sound);
            sound.playing = false;
            sound.paused = false;
            sound.looping = false;
            sound.position = 0;
        });
        "0"
    }

    pub fn pause(&mut self, handle: i64) -> &'static str {
        self.with(handle, |sound, _| {
            if sound.paused {
                return "0"
            }
            sound.position = sound.position();
            sound.paused = true;
            if let Some((_, voice)) = &sound.voice {
                voice.set_paused(true);
            }
            "1"
        })
        .unwrap_or("0")
    }

    pub fn resume(&mut self, handle: i64) -> &'static str {
        self.with(handle, |sound, output| {
            if !sound.paused {
                return "0"
            }
            sound.paused = false;
            if sound.playing {
                if let Some((_, voice)) = &sound.voice {
                    voice.set_paused(false);
                }
            } else {
                // Paused while stopped: plays once from the start
                sound.playing = true;
                sound.looping = false;
                sound.position = 0;
                start(output, sound);
            }
            "1"
        })
        .unwrap_or("0")
    }

    pub fn is_playing(&mut self, handle: i64) -> &'static str {
        self.with(handle, |sound, _| if sound.playing && !sound.paused { "1" } else { "0" }).unwrap_or("-1")
    }

    pub fn is_looping(&mut self, handle: i64) -> &'static str {
        self.with(handle, |sound, _| {
            if sound.playing && !sound.paused && (sound.looping || sound.streamed) { "1" } else { "0" }
        })
        .unwrap_or("-1")
    }

    pub fn is_paused(&mut self, handle: i64) -> &'static str {
        self.with(handle, |sound, _| if sound.paused { "1" } else { "0" }).unwrap_or("0")
    }

    pub fn position(&mut self, handle: i64) -> String {
        self.with(handle, |sound, _| {
            let bytes = sound.position() * sound.data.block_align();
            (if sound.streamed { bytes % STREAM_BUFFER } else { bytes }).to_string()
        })
        .unwrap_or_else(|| "-1".into())
    }

    pub fn set_position(&mut self, handle: i64, bytes: i64) -> &'static str {
        self.with(handle, |sound, _| {
            // Out-of-range positions are ignored, and so is everything while paused
            if sound.streamed || sound.paused || bytes < 0 || bytes as u64 >= sound.length_bytes() {
                return
            }
            let frame = bytes as u64 / sound.data.block_align();
            match &sound.voice {
                Some((_, voice)) => voice.seek(frame),
                // Stopped (PlaySound still starts from 0), or not playing for real
                None => sound.position = frame,
            }
        });
        "1"
    }

    pub fn length(&mut self, handle: i64) -> String {
        self.with(handle, |sound, _| sound.length_bytes().to_string()).unwrap_or_else(|| "-1".into())
    }

    pub fn set_volume(&mut self, handle: i64, volume: i64) -> &'static str {
        self.with(handle, |sound, _| {
            sound.volume = volume.clamp(-10000, 0) as i32;
            sound.update_voice();
        });
        "1"
    }

    pub fn volume(&mut self, handle: i64) -> String {
        self.with(handle, |sound, _| sound.volume.to_string()).unwrap_or_else(|| "0".into())
    }

    pub fn set_pan(&mut self, handle: i64, pan: i64) -> &'static str {
        self.with(handle, |sound, _| {
            sound.pan = pan.clamp(-10000, 10000) as i32;
            sound.update_voice();
        });
        "1"
    }

    pub fn pan(&mut self, handle: i64) -> String {
        self.with(handle, |sound, _| sound.pan.to_string()).unwrap_or_else(|| "0".into())
    }

    pub fn set_freq(&mut self, handle: i64, freq: i64) -> &'static str {
        self.with(handle, |sound, _| {
            // Anything outside DirectSound's range is ignored
            if freq == 0 || (MIN_FREQ..=MAX_FREQ).contains(&freq) {
                sound.freq = freq as u32;
                sound.update_voice();
            }
        });
        "1"
    }

    pub fn freq(&mut self, handle: i64) -> String {
        self.with(handle, |sound, _| sound.freq().to_string()).unwrap_or_else(|| "-1".into())
    }

    pub fn bytes_per_second(&mut self, handle: i64) -> String {
        self.with(handle, |sound, _| (u64::from(sound.data.sample_rate()) * sound.data.block_align()).to_string())
            .unwrap_or_else(|| "-1".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atoi_matches_the_dll() {
        // Values observed from the real DLL (SetSoundPan / SetSoundFreq / SetSoundPosition, then read back)
        for (text, value) in [
            ("2500.7", 2500),
            ("-2500.50", -2500),
            (" 300", 300),
            ("300 ", 300),
            ("12abc", 12),
            ("1e3", 1),
            ("+700", 700),
            ("0x10", 0),
            ("-0", 0),
            ("abc", 0),
            ("", 0),
            ("8000abc", 8000),
            (" 55182792", 55182792),
            ("55182792.0", 55182792),
            ("99999999999", i32::MAX as i64),
            ("-99999999999", i32::MIN as i64),
        ] {
            assert_eq!(atoi(text.as_bytes()), value, "{:?}", text);
        }
    }

    #[test]
    fn gains_follow_directsound() {
        assert_eq!(db_gain(0), 1.0);
        assert_eq!(db_gain(-10000), 0.0);
        assert!((db_gain(-2000) - 0.1).abs() < 1e-6);
    }

    use super::super::mixer::Mixer;
    use std::sync::atomic::AtomicU32;
    use udon::source::Source;

    const OUT_RATE: u32 = 48000;

    /// A 44100 Hz 16-bit stereo WAV of `frames` frames, every sample 0.5.
    fn write_wav(name: &str, frames: u32) -> String {
        let mut file = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x02\0".to_vec();
        file.extend_from_slice(&44100u32.to_le_bytes());
        file.extend_from_slice(&(44100u32 * 4).to_le_bytes());
        file.extend_from_slice(b"\x04\0\x10\0data");
        file.extend_from_slice(&(frames * 4).to_le_bytes());
        for _ in 0..frames * 2 {
            file.extend_from_slice(&16384i16.to_le_bytes());
        }
        let path = std::env::temp_dir().join(format!("gm8-supersound-test-{}-{}.wav", std::process::id(), name));
        std::fs::write(&path, file).unwrap();
        path.to_string_lossy().into_owned()
    }

    struct Rig {
        ss: SuperSound,
        mixer: Mixer,
        handle: MixerHandle,
    }

    impl Rig {
        fn new() -> Self {
            let rate = SampleRate::new(OUT_RATE).unwrap();
            let channels = ChannelCount::new(2).unwrap();
            let (mixer, handle) = Mixer::new(rate, channels, Arc::new(AtomicU32::new(1.0f32.to_bits())));
            Self { ss: SuperSound::new(handle.clone(), rate, channels, true), mixer, handle }
        }

        /// Runs the audio for `ms` milliseconds the way a device would (10 ms at a time); returns the last block.
        fn run(&mut self, ms: u32) -> Vec<f32> {
            let mut block = vec![0.0; (OUT_RATE / 100 * 2) as usize];
            for _ in 0..ms / 10 {
                self.mixer.write_samples(&mut block);
            }
            block
        }

        fn state(&mut self, h: i64) -> String {
            format!(
                "playing={} looping={} paused={} pos={} pan={} freq={}",
                self.ss.is_playing(h),
                self.ss.is_looping(h),
                self.ss.is_paused(h),
                self.ss.position(h),
                self.ss.pan(h),
                self.ss.freq(h)
            )
        }

        fn pos(&mut self, h: i64) -> i64 {
            self.ss.position(h).parse().unwrap()
        }
    }

    /// The same steps as the probe of the real DLL (probe3.txt), with its results.
    #[test]
    fn behaves_like_the_real_dll() {
        let mut rig = Rig::new();
        let path = write_wav("long", 44100 * 10);
        let h: i64 = rig.ss.load(&path, false).parse().unwrap();
        assert_eq!(rig.ss.length(h), (44100 * 10 * 4).to_string());
        assert_eq!(rig.state(h), "playing=0 looping=0 paused=0 pos=0 pan=0 freq=44100");

        assert_eq!(rig.ss.play(h, false), "0");
        assert_eq!(rig.state(h), "playing=1 looping=0 paused=0 pos=0 pan=0 freq=44100");
        rig.run(1000);
        assert!((rig.pos(h) - 176400).abs() <= 8, "{}", rig.pos(h));
        assert_eq!(rig.ss.play(h, false), "0");
        assert_eq!(rig.pos(h), 0, "PlaySound restarts");
        assert_eq!(rig.ss.play(h, true), "0");
        assert_eq!(rig.state(h), "playing=1 looping=1 paused=0 pos=0 pan=0 freq=44100");
        rig.run(500);

        assert_eq!(rig.ss.pause(h), "1");
        let paused_at = rig.pos(h);
        assert_eq!(rig.state(h), format!("playing=0 looping=0 paused=1 pos={} pan=0 freq=44100", paused_at));
        rig.run(400);
        assert_eq!(rig.pos(h), paused_at, "paused sounds don't move");
        assert_eq!(rig.ss.pause(h), "0");
        assert_eq!(rig.ss.resume(h), "1");
        assert_eq!(rig.state(h), format!("playing=1 looping=1 paused=0 pos={} pan=0 freq=44100", paused_at));
        assert_eq!(rig.ss.resume(h), "0");

        assert_eq!(rig.ss.pause(h), "1");
        assert_eq!(rig.ss.play(h, false), "0");
        assert_eq!(rig.state(h), "playing=1 looping=0 paused=0 pos=0 pan=0 freq=44100", "play while paused");
        assert_eq!(rig.ss.pause(h), "1");
        assert_eq!(rig.ss.play(h, true), "0");
        assert_eq!(rig.state(h), "playing=1 looping=1 paused=0 pos=0 pan=0 freq=44100", "loop while paused");
        assert_eq!(rig.ss.stop(h), "0");
        assert_eq!(rig.state(h), "playing=0 looping=0 paused=0 pos=0 pan=0 freq=44100");
        assert_eq!(rig.ss.stop(h), "0");
        assert_eq!(rig.ss.pause(h), "1");
        assert_eq!(rig.state(h), "playing=0 looping=0 paused=1 pos=0 pan=0 freq=44100", "pause while stopped");
        assert_eq!(rig.ss.resume(h), "1");
        assert_eq!(rig.state(h), "playing=1 looping=0 paused=0 pos=0 pan=0 freq=44100", "resume while stopped");
        rig.run(300);
        assert!(rig.pos(h) > 40000);

        assert_eq!(rig.ss.stop(h), "0");
        assert_eq!(rig.ss.set_position(h, 176400), "1");
        assert_eq!(rig.pos(h), 176400, "position set while stopped");
        assert_eq!(rig.ss.play(h, false), "0");
        assert_eq!(rig.pos(h), 0, "play after position set");
        assert_eq!(rig.ss.set_position(h, 352800), "1");
        assert_eq!(rig.pos(h), 352800, "position set while playing");
        rig.run(200);
        assert!((rig.pos(h) - (352800 + 35280)).abs() <= 8, "{}", rig.pos(h));
        assert_eq!(rig.ss.set_position(h, 353), "1");
        assert_eq!(rig.pos(h), 352, "unaligned position");
        for bad in [-5, 999999999, 44100 * 10 * 4] {
            assert_eq!(rig.ss.set_position(h, bad), "1");
        }
        assert_eq!(rig.pos(h), 352, "out-of-range positions are ignored");
        assert_eq!(rig.ss.set_position(h, 44100 * 10 * 4 - 4), "1");
        assert_eq!(rig.pos(h), 44100 * 10 * 4 - 4);
        assert_eq!(rig.ss.pause(h), "1");
        assert_eq!(rig.ss.set_position(h, 1000000), "1");
        assert_eq!(rig.pos(h), 44100 * 10 * 4 - 4, "position set while paused");
        assert_eq!(rig.ss.resume(h), "1");
        assert_eq!(rig.ss.stop(h), "0");

        for (pan, read) in [(-10000, -10000), (10000, 10000), (20000, 10000), (2500, 2500), (0, 0)] {
            assert_eq!(rig.ss.set_pan(h, pan), "1");
            assert_eq!(rig.ss.pan(h), read.to_string());
        }
        for (freq, read) in [(22050, 22050), (50, 22050), (100, 100), (99, 100), (1000, 1000), (300000, 1000)] {
            assert_eq!(rig.ss.set_freq(h, freq), "1");
            assert_eq!(rig.ss.freq(h), read.to_string());
        }
        for (freq, read) in [(200000, 200000), (100001, 100001), (100000, 100000), (0, 44100)] {
            assert_eq!(rig.ss.set_freq(h, freq), "1");
            assert_eq!(rig.ss.freq(h), read.to_string());
        }

        assert_eq!(rig.ss.free(h), "0");
        assert_eq!(rig.state(h), "playing=-1 looping=-1 paused=0 pos=-1 pan=0 freq=-1");
        assert_eq!(rig.ss.free(h), "0");
        assert_eq!(rig.ss.load(&format!("{}.missing", path), false), "No");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn one_shots_end_and_loops_wrap() {
        let mut rig = Rig::new();
        let path = write_wav("short", 8820); // 0.2 s
        let h: i64 = rig.ss.load(&path, false).parse().unwrap();
        rig.ss.play(h, false);
        rig.run(300);
        assert_eq!(rig.state(h), "playing=0 looping=0 paused=0 pos=0 pan=0 freq=44100", "after a one-shot ends");
        assert_eq!(rig.ss.resume(h), "0", "resume after the end does nothing");
        assert_eq!(rig.ss.is_playing(h), "0");

        rig.ss.play(h, true);
        rig.run(300);
        assert_eq!(rig.ss.is_playing(h), "1");
        // 0.3 s into a 0.2 s loop
        assert!((rig.pos(h) - 4410 * 4).abs() <= 8, "{}", rig.pos(h));
        rig.ss.stop(h);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn streamed_sounds_report_the_stream_buffer() {
        let mut rig = Rig::new();
        let path = write_wav("stream", 44100 * 2);
        let h: i64 = rig.ss.load(&path, true).parse().unwrap();
        assert_eq!(rig.ss.length(h), "65536");
        rig.ss.play(h, false);
        assert_eq!(rig.ss.is_looping(h), "1", "a playing streamed sound always reads as looping");
        rig.run(1000);
        assert!((rig.pos(h) - 176400 % 65536).abs() <= 8, "{}", rig.pos(h));
        rig.ss.stop(h);
        assert_eq!(rig.ss.set_position(h, 1000), "1");
        assert_eq!(rig.pos(h), 0, "position can't be set on a streamed sound");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn volume_and_pan_reach_the_output() {
        let mut rig = Rig::new();
        let path = write_wav("level", 44100 * 2);
        let h: i64 = rig.ss.load(&path, false).parse().unwrap();
        rig.ss.play(h, true);
        let block = rig.run(100);
        assert!((block[0] - 0.5).abs() < 1e-3 && (block[1] - 0.5).abs() < 1e-3, "{:?}", &block[..2]);
        rig.ss.set_volume(h, -2000); // 0.1
        rig.ss.set_pan(h, 10000); // left side silent
        rig.run(20); // let the gain ramp finish
        let block = rig.run(10);
        assert!(block[0].abs() < 1e-6 && (block[1] - 0.05).abs() < 1e-3, "{:?}", &block[..2]);
        // GM's sound_stop_all doesn't touch it
        rig.handle.stop_all().unwrap();
        let block = rig.run(10);
        assert_eq!(rig.ss.is_playing(h), "1");
        assert!((block[1] - 0.05).abs() < 1e-3);
        rig.mixer.reset();
        assert_eq!(rig.ss.is_playing(h), "0", "a voice the mixer dropped reads as stopped");
        let _ = std::fs::remove_file(path);
    }
}
