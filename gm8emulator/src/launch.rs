//! A small entry point for front ends that only play games normally, such as the Android app.
//! It does the same as running the desktop executable with just a game file, without any TAS options.

use crate::{
    game::{Game, GameClock, PlayType},
    gml,
};
use std::path::{Path, PathBuf};

pub use crate::game::programs::{take_next_game, NextGame};

/// Loads the game executable at `path` and plays it until the game ends.
/// The game's folder becomes the working directory, so saves are written next to the game, as on Windows.
/// `registry` is the file that keeps what games write to the registry (see game/registry.rs); without one, it only
/// lasts until the game ends. Afterwards, `take_next_game` tells whether the game started another game to take over.
pub fn play(path: &Path, registry: Option<PathBuf>) -> Result<(), String> {
    if let Some(registry) = registry {
        crate::game::registry::set_file(registry);
    }
    let mut file = std::fs::read(path).map_err(|e| format!("failed to open '{}': {}", path.display(), e))?;
    let (assets, gms_data) = match crate::gms::find_data(path, &file) {
        // A GameMaker: Studio game (see gms.rs)
        Some(data) => {
            drop(file);
            let (assets, data) = crate::gms::load(data)?;
            (assets, Some(data))
        },
        None => {
            let assets = gm8exe::reader::from_exe(&mut file, None::<fn(&str)>, false, true)
                .map_err(|e| format!("failed to load '{}' - {}", path.display(), e))?;
            drop(file);
            (assets, None)
        },
    };
    let absolute_path = path.canonicalize().map_err(|e| format!("failed to resolve game path: {}", e))?;
    let game_args = vec![path.to_string_lossy().into_owned()];

    let mut game = Game::launch(
        assets,
        absolute_path,
        game_args,
        None,
        encoding_rs::SHIFT_JIS,
        true,
        0,
        false,
        PlayType::Normal,
    )
    .map_err(|e| format!("failed to launch game: {}", e))?;
    if let Some(data) = gms_data {
        crate::gms::attach(&mut game, data)?;
    }
    // Runtime errors can be ignored, as in GM8 (see game/runtime_errors.rs)
    game.ignore_errors = true;

    // Remember what to clean up, because running the game takes ownership of it
    let temp_dir: PathBuf = game.decode_str(game.temp_directory.as_ref()).into_owned().into();
    let files_to_delete = game
        .included_files
        .iter()
        .filter(|i| i.remove_at_end)
        .map(|i| PathBuf::from(game.decode_str(i.name.as_ref()).into_owned()))
        .collect::<Vec<_>>();

    game.clock = GameClock::SpoofedNanos(gml::datetime::now_as_nanos());
    let result = game.run();

    for file in files_to_delete {
        std::fs::remove_file(file).ok();
    }
    std::fs::remove_dir_all(temp_dir).ok();
    result.map_err(|e| format!("runtime error: {}", e))
}
