//! Re-implementation of bGM.exe, a small music player program that some GameMaker 8 fangames run with
//! execute_program, e.g. "i wanna be the rukimin" and "I wanna Classic". Local patch for the Android port: Windows
//! programs can't run there, and on Windows it saves running a program that came with a downloaded game.
//!
//! Games drive it through the "bGM Scripts" (GML, ver 1.0.0) they include, which describe every option. Each
//! bGM_play starts a bGM.exe that plays one file until the game's window goes away, and the other scripts start a
//! bGM.exe that passes a command on to the player with the given id:
//! - play:    -f "<file>" -v <volume> -p <pan> -s <pitch> -w <window handle> -i <id> [-L] [-e]
//!            file: mp3/ogg/mod/it/xm/s3m, relative to the game's working directory or a full path; volume 0..1;
//!            pan -1 (left)..1 (right); pitch (playback speed) 0.5..2; -L loops; -e shows a debugging console
//! - control: -t <id> -<command>, with command one of
//!            o            pause, or resume if paused
//!            r            back to the start (a playing sound plays on)
//!            m            stop
//!            d            stop and close (the id isn't used again)
//!            v <volume>, p <pan>, s <pitch>
//!            L, u         loop, don't loop
//! An id looks like "GAME=<number picked when the game starts>:SND=<n>".
//!
//! Volume is taken as linear gain, and pan turns down the other side, as audiere (which bGM.exe plays with) does.
//! MOD/IT/XM/S3M (tracker music) isn't supported: those files play nothing.

use super::{
    dll_audio::{decode::SoundData, read_file, voice::VoiceShared, Output},
    mixer::MixerHandle,
};
use std::{collections::HashMap, sync::Arc};
use udon::source::{ChannelCount, SampleRate};

#[derive(Clone, Copy, PartialEq)]
enum State {
    Playing,
    Paused,
    Stopped,
}

struct Player {
    data: SoundData,
    volume: f32,
    pan: f32,
    pitch: f32,
    looping: bool,
    state: State,
    /// Where a stopped sound plays from next, in frames
    position: u64,
    voice: Option<(u64, Arc<VoiceShared>)>,
}

impl Player {
    fn gains(&self) -> (f32, f32) {
        (self.volume * (1.0 - self.pan.max(0.0)), self.volume * (1.0 + self.pan.min(0.0)))
    }

    fn freq(&self) -> u32 {
        (self.data.sample_rate() as f32 * self.pitch).round().max(1.0) as u32
    }

    /// Whether the voice played to its end (a sound that doesn't loop then counts as stopped, back at the start)
    fn finished(&self) -> bool {
        self.voice.as_ref().map_or(false, |(_, voice)| voice.finished())
    }

    fn start(&mut self, output: &Output) {
        self.stop_voice(output);
        let shared = Arc::new(VoiceShared::new(self.gains(), self.freq(), self.position));
        shared.set_loop_count(if self.looping { -1 } else { 0 });
        if let Some(id) = output.start(self.data.decoder(), self.data.channels(), shared.clone()) {
            self.voice = Some((id, shared));
        }
        self.state = State::Playing;
    }

    fn stop_voice(&mut self, output: &Output) {
        if let Some((id, _)) = self.voice.take() {
            output.stop(id);
        }
    }
}

pub struct Bgm {
    players: HashMap<String, Player>,
    output: Output,
}

/// What a control command asks for
enum Command {
    PauseOrResume,
    Reset,
    Stop,
    Close,
    Volume(f32),
    Pan(f32),
    Pitch(f32),
    Loop(bool),
}

impl Bgm {
    /// `enabled`: whether sounds are actually played (they're still tracked if not).
    pub fn new(mixer: MixerHandle, rate: SampleRate, channels: ChannelCount, enabled: bool) -> Self {
        Self { players: HashMap::new(), output: Output::new(mixer, rate, channels, enabled) }
    }

    /// Does what running bGM.exe with these arguments would do. `to_path` turns a file name the game gave into a
    /// path for this system.
    pub fn run(&mut self, args: &[String], to_path: impl Fn(&str) -> String) {
        let number = |i: usize| args.get(i).and_then(|s| s.trim().parse::<f32>().ok());
        if let Some(t) = args.iter().position(|a| a == "-t") {
            let Some(id) = args.get(t + 1) else { return };
            let mut command = None;
            for (i, arg) in args.iter().enumerate().skip(t + 2) {
                command = match arg.as_str() {
                    "-o" => Some(Command::PauseOrResume),
                    "-r" => Some(Command::Reset),
                    "-m" => Some(Command::Stop),
                    "-d" => Some(Command::Close),
                    "-v" => number(i + 1).map(|v| Command::Volume(v.clamp(0.0, 1.0))),
                    "-p" => number(i + 1).map(|p| Command::Pan(p.clamp(-1.0, 1.0))),
                    "-s" => number(i + 1).map(|s| Command::Pitch(s.clamp(0.5, 2.0))),
                    "-L" => Some(Command::Loop(true)),
                    "-u" => Some(Command::Loop(false)),
                    _ => continue,
                };
                break
            }
            match command {
                Some(command) => self.control(id, command),
                None => eprintln!("bGM: no command in {:?}", args),
            }
            return
        }

        let (mut file, mut id, mut looping) = (None, None, false);
        let (mut volume, mut pan, mut pitch) = (0.5, 0.0, 1.0);
        for (i, arg) in args.iter().enumerate() {
            match arg.as_str() {
                "-f" => file = args.get(i + 1),
                "-i" => id = args.get(i + 1),
                "-v" => volume = number(i + 1).unwrap_or(volume).clamp(0.0, 1.0),
                "-p" => pan = number(i + 1).unwrap_or(pan).clamp(-1.0, 1.0),
                "-s" => pitch = number(i + 1).unwrap_or(pitch).clamp(0.5, 2.0),
                "-L" => looping = true,
                _ => (),
            }
        }
        let (Some(file), Some(id)) = (file, id) else {
            eprintln!("bGM: no file or id in {:?}", args);
            return
        };
        let Some(data) = read_file(&to_path(file)).and_then(SoundData::new) else {
            eprintln!("bGM: couldn't play {}", file);
            return
        };
        // A player with the same id would be a separate bGM.exe the game can no longer reach; leaving it playing
        // helps nobody
        if let Some(mut old) = self.players.remove(id) {
            old.stop_voice(&self.output);
        }
        let mut player = Player { data, volume, pan, pitch, looping, state: State::Stopped, position: 0, voice: None };
        player.start(&self.output);
        self.players.insert(id.clone(), player);
    }

    fn control(&mut self, id: &str, command: Command) {
        if let Command::Close = command {
            if let Some(mut player) = self.players.remove(id) {
                player.stop_voice(&self.output);
            }
            return
        }
        let Some(player) = self.players.get_mut(id) else { return };
        if player.state == State::Playing && player.finished() {
            player.stop_voice(&self.output);
            player.state = State::Stopped;
            player.position = 0;
        }
        match command {
            Command::PauseOrResume => match player.state {
                State::Playing => {
                    if let Some((_, voice)) = &player.voice {
                        voice.set_paused(true);
                    }
                    player.state = State::Paused;
                },
                State::Paused => {
                    if let Some((_, voice)) = &player.voice {
                        voice.set_paused(false);
                    }
                    player.state = State::Playing;
                },
                State::Stopped => player.start(&self.output),
            },
            Command::Reset => {
                player.position = 0;
                if let Some((_, voice)) = &player.voice {
                    voice.seek(0);
                }
            },
            Command::Stop => {
                player.stop_voice(&self.output);
                player.state = State::Stopped;
                player.position = 0;
            },
            Command::Volume(volume) => {
                player.volume = volume;
                if let Some((_, voice)) = &player.voice {
                    voice.set_gains(player.gains());
                }
            },
            Command::Pan(pan) => {
                player.pan = pan;
                if let Some((_, voice)) = &player.voice {
                    voice.set_gains(player.gains());
                }
            },
            Command::Pitch(pitch) => {
                player.pitch = pitch;
                if let Some((_, voice)) = &player.voice {
                    voice.set_freq(player.freq());
                }
            },
            Command::Loop(looping) => {
                player.looping = looping;
                if let Some((_, voice)) = &player.voice {
                    voice.set_loop_count(if looping { -1 } else { 0 });
                }
            },
            Command::Close => (), // handled above
        }
    }
}
