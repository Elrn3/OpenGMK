//! Programs that games start with execute_program and that the emulator takes the place of (local change, not
//! upstream). Windows programs can't run on Android, and the programs that come with a downloaded game shouldn't be
//! run anywhere else either:
//! - bGM.exe, a music player: played by audio/bgm.rs
//! - another GameMaker 8 game, e.g. the real game that "I wanna Classic" unpacks and then starts: the current game
//!   ends, and the front end starts the other one (see `take_next_game`)

use crate::game::{audio, Game};
use crate::gml::file;
use std::{
    path::{Path, PathBuf},
    sync::Mutex,
};

/// A game that the game started to take over from it
pub struct NextGame {
    /// The game's exe
    pub path: PathBuf,
    /// The arguments it was given
    pub args: Vec<String>,
}

static NEXT_GAME: Mutex<Option<NextGame>> = Mutex::new(None);

/// The game that the game which just ended started to take over from it, if any. Front ends start it next, as if it
/// had been started on its own.
pub fn take_next_game() -> Option<NextGame> {
    NEXT_GAME.lock().ok()?.take()
}

/// Whether the file is a game the emulator can play. Only a few small parts of it are looked at.
fn is_gm8_game(path: &Path) -> bool {
    let Ok(mut exe) = std::fs::read(path) else { return false };
    // A broken exe could make the reader panic; that only means it isn't a game we can play
    std::panic::catch_unwind(move || gm8exe::reader::inspect_exe(&mut exe).is_game).unwrap_or(false)
}

impl Game {
    /// Takes the place of the program in `command` (the program and its arguments, as execute_program split them)
    /// if it's one the emulator knows. Returns whether it did.
    pub fn run_known_program(&mut self, command: &[String], wait: bool) -> bool {
        let Some((program, args)) = command.split_first() else { return false };
        let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
        if name.eq_ignore_ascii_case("bgm.exe") {
            self.audio.bgm.run(args, |file| file::to_path(file).into_owned());
            return true
        }
        let Some(path) = audio::find_file(&file::to_path(program)) else { return false };
        if !is_gm8_game(&path) {
            return false
        }
        // (Not canonicalize, which would give a Windows path the \\?\ prefix; and std::path::absolute needs a newer
        // Rust than the 1.77 that OpenGMK keeps to)
        let path = match std::env::current_dir() {
            Ok(dir) if path.is_relative() => dir.join(path),
            _ => path,
        };
        if wait {
            // The game would carry on once the other one ends, but only one game can run at a time
            eprintln!("execute_program: can't play {} while this game waits for it", path.display());
            return false
        }
        eprintln!("execute_program: {} takes over from this game", path.display());
        if let Ok(mut next) = NEXT_GAME.lock() {
            *next = Some(NextGame { path, args: args.to_vec() });
        }
        // The other game runs on its own from here, so this one ends after this frame
        self.close_requested = true;
        true
    }
}
