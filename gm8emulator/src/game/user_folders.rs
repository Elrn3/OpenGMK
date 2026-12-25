//! A Windows user's folders, for games on systems that have none of them (IWannaOpen).
//!
//! Many games save in AppData. They find it with an environment variable, or from the temporary folder's name:
//! `C:\Users\NAME\AppData\Local\Temp\gm_ttt_12345`. Elsewhere, games get names like these too, and the game's own
//! folder stands in for the user's: `C:\Users\Player\AppData\Roaming\Game` is `AppData/Roaming/Game` in it, so the
//! saves are kept and deleted with the game. Only the temporary folder is where the system wants it.

use std::{
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
};

const USER: &str = "C:\\Users\\Player";
const ROAMING: &str = "AppData\\Roaming";
const LOCAL: &str = "AppData\\Local";
const TEMP: &str = "AppData\\Local\\Temp";

struct Folders {
    /// What `USER` stands for
    user: PathBuf,
    /// What `TEMP` in it stands for
    temp: PathBuf,
}

static FOLDERS: Mutex<Option<Folders>> = Mutex::new(None);

fn folders() -> MutexGuard<'static, Option<Folders>> {
    FOLDERS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Sets what the folders stand for, unless games can have the real ones: `temp` is the game's temporary folder. Gives
/// the name games are to know that one by.
pub fn set(user: &Path, temp: &Path) -> String {
    let mut folders = folders();
    *folders = None;
    let real = temp.to_string_lossy().into_owned();
    if crate::report::os() == "windows" {
        return real
    }
    let (Some(parent), Some(name)) = (temp.parent(), temp.file_name()) else { return real };
    let name = format!("{}\\{}\\{}", USER, TEMP, name.to_string_lossy());
    *folders = Some(Folders { user: user.into(), temp: parent.into() });
    name
}

/// The path that one in the folders stands for, or None for any other
pub fn real(path: &str) -> Option<PathBuf> {
    // Every file name comes through here, and hardly any is one of these
    let rest = below(path, USER)?;
    let folders = folders();
    let folders = folders.as_ref()?;
    if let Some(rest) = below(rest, TEMP) {
        return Some(join(&folders.temp, rest))
    }
    if below(rest, "AppData").is_some() {
        // Games count on these to be there
        for folder in [ROAMING, LOCAL] {
            let _ = std::fs::create_dir_all(join(&folders.user, folder));
        }
    }
    Some(join(&folders.user, rest))
}

/// What comes after `folder` in a path, if it's in there. Upper and lower case are the same, and so are `\` and `/`.
fn below<'a>(path: &'a str, folder: &str) -> Option<&'a str> {
    let start = path.get(..folder.len())?;
    let same = |a: u8, b: u8| a.eq_ignore_ascii_case(&b) || (matches!(a, b'\\' | b'/') && b == b'\\');
    if !start.bytes().zip(folder.bytes()).all(|(a, b)| same(a, b)) {
        return None
    }
    match path[folder.len()..].strip_prefix(['\\', '/']) {
        Some(rest) => Some(rest.trim_start_matches(['\\', '/'])),
        None => path[folder.len()..].is_empty().then_some(""),
    }
}

/// A path in a folder. It ends with a separator if `rest` does.
fn join(folder: &Path, rest: &str) -> PathBuf {
    let mut path = folder.to_path_buf();
    if !rest.is_empty() {
        path.push(rest.replace(['\\', '/'], std::path::MAIN_SEPARATOR_STR));
    }
    path
}

/// An environment variable that has to do with the folders, or None where games can have the real ones. The others are
/// empty.
pub fn variable(name: &str) -> Option<String> {
    folders().as_ref()?;
    let folder = |folder: &str| format!("{}\\{}", USER, folder);
    Some(match name.to_ascii_uppercase().as_str() {
        "APPDATA" => folder(ROAMING),
        "LOCALAPPDATA" => folder(LOCAL),
        "TEMP" | "TMP" => folder(TEMP),
        "USERPROFILE" => USER.into(),
        "HOMEDRIVE" | "SYSTEMDRIVE" => "C:".into(),
        "HOMEPATH" => USER[2..].into(),
        _ => String::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_in_the_folders() {
        assert_eq!(below("C:\\Users\\Player\\AppData\\x", USER), Some("AppData\\x"));
        assert_eq!(below("c:/users/PLAYER/", USER), Some(""));
        assert_eq!(below("C:\\Users\\Player", USER), Some(""));
        assert_eq!(below("C:\\Users\\Players\\x", USER), None);
        assert_eq!(below("C:\\Users", USER), None);
        // Not cut in the middle of a character
        assert_eq!(below("C:\\Users\\Playé\\x", USER), None);
        assert_eq!(below("AppData\\\\Roaming", "AppData"), Some("Roaming"));

        let folder = Path::new("game");
        assert_eq!(join(folder, ""), folder);
        assert_eq!(join(folder, "a\\b/c.txt"), folder.join("a").join("b").join("c.txt"));
        assert!(join(folder, "a\\").to_string_lossy().ends_with(std::path::MAIN_SEPARATOR));
    }
}
