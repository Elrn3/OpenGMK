//! A small entry point for front ends that only play games normally, such as the Android app.
//! It does the same as running the desktop executable with just a game file, without any TAS options.

use crate::{
    game::{Game, GameClock, PlayType},
    gml, report,
};
use std::path::{Path, PathBuf};

pub use crate::game::programs::{take_next_game, NextGame};

/// Loads the game executable at `path` and plays it until the game ends.
/// The game's folder becomes the working directory, so saves are written next to the game, as on Windows.
/// `registry` is the file that keeps what games write to the registry (see game/registry.rs); without one, it only
/// lasts until the game ends. With `report`, what happens is recorded so that bug reports can be saved (see report.rs).
/// Afterwards, `take_next_game` tells whether the game started another game to take over.
pub fn play(path: &Path, registry: Option<PathBuf>, report: Option<report::Settings>) -> Result<(), String> {
    if let Some(registry) = registry {
        crate::game::registry::set_file(registry);
    }
    remove_old_temp_folders(&std::env::temp_dir(), path);
    let mut file = std::fs::read(path).map_err(|e| format!("failed to open '{}': {}", path.display(), e))?;
    if let Some(settings) = report {
        report::enable(settings, path, &file);
        crate::devtest::start_replay()?;
    }
    if crate::pc::is_game(path, &file) {
        // One that can only be played by running its exe (see pc.rs)
        return crate::pc::play(path, &file, std::env::var_os("GM8DEV_NO_LIMIT").is_none())
    }
    let (assets, gms_data) = match crate::gms::find_data(path, &file) {
        // A GameMaker: Studio game (see gms.rs)
        Some(data) => {
            let shapes = crate::gms::shapes::find(&file);
            drop(file);
            let (assets, data) = crate::gms::load(data)?;
            (assets, Some((data, shapes)))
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
    if let Some((data, shapes)) = gms_data {
        crate::gms::attach(&mut game, data, shapes)?;
    }
    // Runtime errors can be ignored, as in GM8 (see game/runtime_errors.rs)
    game.ignore_errors = true;
    if std::env::var_os("GM8DEV_NO_LIMIT").is_some() {
        game.frame_limiter = false;
        game.renderer.set_vsync(false);
    }

    // Remember what to clean up, because running the game takes ownership of it
    let temp_dir: PathBuf = gml::file::to_path(&game.decode_str(game.temp_directory.as_ref())).into_owned().into();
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

/// Removes the temp folders of games that the system ended before they could do it themselves, as Android does with apps
/// in the background. (Only one game runs at a time.) `exe` may be in one of them, if a game unpacked another one there.
fn remove_old_temp_folders(dir: &Path, exe: &Path) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if entry.file_name().to_string_lossy().starts_with("gm_ttt_") && !exe.starts_with(entry.path()) {
            std::fs::remove_dir_all(entry.path()).ok();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_temp_folders() {
        let dir = std::env::temp_dir().join(format!("gm8-launch-test-{}", std::process::id()));
        for folder in ["gm_ttt_1/gm82", "gm_ttt_22", "gm_ttt_333/game", "reports"] {
            std::fs::create_dir_all(dir.join(folder)).unwrap();
        }
        std::fs::write(dir.join("gm_ttt_1/gm82/a.dll"), "").unwrap();
        remove_old_temp_folders(&dir, &dir.join("gm_ttt_333/game/game.exe"));
        let mut left: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        left.sort();
        assert_eq!(left, ["gm_ttt_333", "reports"]);
        remove_old_temp_folders(&dir.join("not there"), Path::new("game.exe"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
