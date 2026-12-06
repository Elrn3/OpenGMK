//! A small entry point for front ends that only play games normally, such as the Android app.
//! It does the same as running the desktop executable with just a game file, without any TAS options.

use crate::{
    game::{Game, GameClock, PlayType},
    gml,
};
use std::path::{Path, PathBuf};

/// Loads the game executable at `path` and plays it until the game ends.
/// The game's folder becomes the working directory, so saves are written next to the game, as on Windows.
pub fn play(path: &Path) -> Result<(), String> {
    let mut file = std::fs::read(path).map_err(|e| format!("failed to open '{}': {}", path.display(), e))?;
    let assets = gm8exe::reader::from_exe(&mut file, None::<fn(&str)>, false, true)
        .map_err(|e| format!("failed to load '{}' - {}", path.display(), e))?;
    drop(file);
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
