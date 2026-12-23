//! Port of zzzzdat/paths.py, plus load_config/save_config from zzzzdat/disc.py.
//!
//! Two kinds of location:
//!
//! * **Shipped, read-only data** ([`package_data_dir`], holding `index/`): found
//!   through the `MSSB_EDITOR_DATA` environment variable, else next to the
//!   executable, else by walking up from the executable to a folder that has
//!   `index/GYQE01.json`. That last step is for development, where the
//!   executable sits in `target/` inside the repository.
//! * **Per-user, writable data** ([`data_dir`]): config.json, cache/, extracted/.
//!   The Rust program is always the installed app, so this is always the
//!   platform's application-data folder:
//!
//!   ```text
//!   Windows   %APPDATA%\MSSB Editor
//!   macOS     ~/Library/Application Support/MSSB Editor
//!   Linux     $XDG_DATA_HOME/mssb-editor  (default ~/.local/share/mssb-editor)
//!   ```
//!
//!   `MSSB_EDITOR_HOME` overrides that folder.
//!
//! Config is kept as a `serde_json::Map`, so keys this code does not know
//! survive a load and save. The typed helpers below cover the keys in use.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde_json::{Map, Value};

/// The name of the app's data folder.
pub const APP_NAME: &str = "MSSB Editor";
/// The config file inside the data folder.
pub const CONFIG_FILE: &str = "config.json";
/// The config key for the chosen game.
pub const KEY_GAME: &str = "game";
/// The config key for the extracted folder paired with an image.
pub const KEY_FILES: &str = "files";
/// The release each decomp folder is open as: `{folder: ID}`.
pub const KEY_RELEASES: &str = "releases";

/// The file that marks a folder as the shipped data folder.
const INDEX_MARKER: &str = "index/GYQE01.json";

/// The folder the program was started from (empty path when it is unknown).
pub fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// The home folder: USERPROFILE on Windows, HOME elsewhere.
pub(crate) fn home_dir() -> PathBuf {
    let vars: &[&str] = if cfg!(windows) {
        &["USERPROFILE", "HOME"]
    } else {
        &["HOME"]
    };
    for var in vars {
        if let Some(v) = non_empty_env(var) {
            return PathBuf::from(v);
        }
    }
    PathBuf::from(".")
}

fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

/// Expands a leading `~` to the home folder, as Python's `expanduser` does.
pub fn expand_user(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    if s == "~" {
        return home_dir();
    }
    if let Some(rest) = s.strip_prefix("~/").or_else(|| s.strip_prefix("~\\")) {
        return home_dir().join(rest);
    }
    p.to_path_buf()
}

/// Makes a path absolute with symlinks resolved, as Python's `resolve()` does,
/// without the `\\?\` prefix Windows canonicalisation adds. A path that does
/// not exist is made absolute and returned as it is.
pub fn resolve_path(p: &Path) -> PathBuf {
    let p = expand_user(p);
    if let Ok(c) = fs::canonicalize(&p) {
        return strip_verbatim(&c);
    }
    if p.is_absolute() {
        return p;
    }
    match std::env::current_dir() {
        Ok(cwd) => cwd.join(p),
        Err(_) => p,
    }
}

/// Removes the `\\?\` (or `\\?\UNC\`) prefix that Windows canonicalisation adds.
fn strip_verbatim(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    p.to_path_buf()
}

/// True when the shipped index is found in `dir`.
fn has_index(dir: &Path) -> bool {
    dir.join(INDEX_MARKER).is_file()
}

/// The shipped read-only data folder (the one holding `index/`).
///
/// Order: `MSSB_EDITOR_DATA`, then the executable's own folder, then each
/// ancestor of the executable, then the macOS and Linux bundles' resource
/// folders. When none has the index, the executable's
/// folder is returned so callers get a clear "not found" later.
pub fn package_data_dir() -> PathBuf {
    if let Some(d) = non_empty_env("MSSB_EDITOR_DATA") {
        return PathBuf::from(d);
    }
    let exe = exe_dir();
    for dir in exe.ancestors() {
        if has_index(dir) {
            return dir.to_path_buf();
        }
    }
    // where the app bundles put their resources: Contents/Resources beside
    // Contents/MacOS on macOS, usr/lib/<product> beside usr/bin on Linux
    // (Windows keeps them next to the executable, found above)
    if let Some(up) = exe.parent() {
        for dir in [up.join("Resources"), up.join("lib").join("MSSB Editor")] {
            if has_index(&dir) {
                return dir;
            }
        }
    }
    exe
}

/// The folder of the shipped index files (`index/`).
pub fn index_dir() -> PathBuf {
    package_data_dir().join("index")
}

/// The per-user writable data folder.
pub fn data_dir() -> PathBuf {
    if let Some(env) = non_empty_env("MSSB_EDITOR_HOME") {
        return expand_user(Path::new(&env));
    }
    if cfg!(windows) {
        let base = non_empty_env("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(home_dir);
        return base.join(APP_NAME);
    }
    if cfg!(target_os = "macos") {
        return home_dir()
            .join("Library")
            .join("Application Support")
            .join(APP_NAME);
    }
    let base = non_empty_env("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".local").join("share"));
    base.join("mssb-editor")
}

/// The config file: `config.json` in the data folder.
pub fn config_path() -> PathBuf {
    data_dir().join(CONFIG_FILE)
}

/// The download and decode cache folder.
pub fn cache_dir() -> PathBuf {
    data_dir().join("cache")
}

/// Where exports go. On Windows, without `MSSB_EDITOR_HOME`, that is
/// `Documents/MSSB Editor/extracted` so a person finds the files; elsewhere it
/// is `extracted/` in the data folder.
///
/// Limitation: Python asks the shell for the Documents folder, which honours a
/// redirected Documents folder. This code uses `%USERPROFILE%\Documents`.
pub fn extract_dir() -> PathBuf {
    if cfg!(windows) && non_empty_env("MSSB_EDITOR_HOME").is_none() {
        let docs = home_dir().join("Documents");
        if docs.is_dir() {
            return docs.join(APP_NAME).join("extracted");
        }
    }
    data_dir().join("extracted")
}

/// Creates the data and cache folders if they are missing.
pub fn ensure_dirs() -> io::Result<()> {
    fs::create_dir_all(data_dir())?;
    fs::create_dir_all(cache_dir())
}

/// Reads a config file. A missing, unreadable or malformed file, or one whose
/// top level is not an object, gives an empty map, as Python's `load_config` does.
pub fn load_config_at(path: &Path) -> Map<String, Value> {
    let Ok(text) = fs::read_to_string(path) else {
        return Map::new();
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(m)) => m,
        _ => Map::new(),
    }
}

/// Reads the config file in the data folder. See [`load_config_at`].
pub fn load_config() -> Map<String, Value> {
    load_config_at(&config_path())
}

/// Writes a config file with one-space indentation (as Python's `indent=1`),
/// creating its folder first.
pub fn save_config_at(path: &Path, cfg: &Map<String, Value>) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    let mut out = Vec::new();
    let formatter = serde_json::ser::PrettyFormatter::with_indent(b" ");
    let mut ser = serde_json::Serializer::with_formatter(&mut out, formatter);
    serde::Serialize::serialize(&Value::Object(cfg.clone()), &mut ser)
        .context("encoding config")?;
    // a file that can't be read is kept beside the new one, since its settings aren't in `cfg`
    let old = fs::read_to_string(path).unwrap_or_default();
    if !old.is_empty() && serde_json::from_str::<Map<String, Value>>(&old).is_err() {
        let _ = fs::rename(path, path.with_extension("json.bad"));
    }
    crate::edit::write_whole(path, &out)
}

/// Writes the config file in the data folder. See [`save_config_at`].
pub fn save_config(cfg: &Map<String, Value>) -> Result<()> {
    save_config_at(&config_path(), cfg)
}

/// The chosen game: the `game` key, when it is a non-empty string.
pub fn game_setting(cfg: &Map<String, Value>) -> Option<PathBuf> {
    path_setting(cfg, KEY_GAME)
}

/// The extracted folder paired with the chosen image: the `files` key.
pub fn files_setting(cfg: &Map<String, Value>) -> Option<PathBuf> {
    path_setting(cfg, KEY_FILES)
}

fn path_setting(cfg: &Map<String, Value>, key: &str) -> Option<PathBuf> {
    match cfg.get(key) {
        Some(Value::String(s)) if !s.is_empty() => Some(PathBuf::from(s)),
        _ => None,
    }
}

/// Sets the chosen game, and its paired folder. `files` of `None` removes the
/// pairing. The paths are stored as given; callers resolve them first.
pub fn set_game_setting(cfg: &mut Map<String, Value>, game: &Path, files: Option<&Path>) {
    cfg.insert(
        KEY_GAME.to_string(),
        Value::String(game.to_string_lossy().into_owned()),
    );
    match files {
        Some(f) => {
            cfg.insert(
                KEY_FILES.to_string(),
                Value::String(f.to_string_lossy().into_owned()),
            );
        }
        None => {
            cfg.remove(KEY_FILES);
        }
    }
}

/// The release the decomp folder was last open as.
pub fn release_setting<'a>(cfg: &'a Map<String, Value>, folder: &Path) -> Option<&'a str> {
    let all = cfg.get(KEY_RELEASES)?.as_object()?;
    all.get(folder.to_string_lossy().as_ref())?.as_str()
}

pub fn set_release_setting(cfg: &mut Map<String, Value>, folder: &Path, key: &str) {
    let all = cfg.entry(KEY_RELEASES).or_insert_with(|| Map::new().into());
    if !all.is_object() {
        *all = Map::new().into();
    }
    if let Some(m) = all.as_object_mut() {
        m.insert(folder.to_string_lossy().into_owned(), key.into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mssb-config-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir.join(name)
    }

    #[test]
    fn unknown_keys_survive_a_round_trip() {
        let path = temp_file("roundtrip.json");
        fs::write(
            &path,
            r#"{"game": "C:\\games\\a.iso", "theme": "dark", "nested": {"x": [1, 2]}}"#,
        )
        .unwrap();
        let mut cfg = load_config_at(&path);
        assert_eq!(game_setting(&cfg), Some(PathBuf::from(r"C:\games\a.iso")));
        set_game_setting(
            &mut cfg,
            Path::new("D:/other.iso"),
            Some(Path::new("D:/dump")),
        );
        save_config_at(&path, &cfg).unwrap();
        let again = load_config_at(&path);
        assert_eq!(again.get("theme"), Some(&Value::String("dark".into())));
        assert_eq!(again.get("nested"), cfg.get("nested"));
        assert_eq!(files_setting(&again), Some(PathBuf::from("D:/dump")));
    }

    #[test]
    fn a_bad_config_file_loads_as_empty() {
        let path = temp_file("bad.json");
        fs::write(&path, "not json").unwrap();
        assert!(load_config_at(&path).is_empty());
        fs::write(&path, "[1, 2]").unwrap();
        assert!(load_config_at(&path).is_empty());
        assert!(load_config_at(&temp_file("missing.json")).is_empty());
    }

    #[test]
    fn saving_over_a_bad_config_file_keeps_it() {
        let path = temp_file("damaged.json");
        fs::write(&path, "{\"game\": \"a.iso\"").unwrap();
        save_config_at(&path, &Map::new()).unwrap();
        assert!(fs::read_to_string(path.with_extension("json.bad"))
            .unwrap()
            .contains("a.iso"));
        assert_eq!(fs::read_to_string(&path).unwrap(), "{}");
    }

    #[test]
    fn set_game_without_files_removes_the_pairing() {
        let mut cfg = Map::new();
        set_game_setting(&mut cfg, Path::new("a.iso"), Some(Path::new("dump")));
        set_game_setting(&mut cfg, Path::new("a.iso"), None);
        assert!(files_setting(&cfg).is_none());
        assert_eq!(game_setting(&cfg), Some(PathBuf::from("a.iso")));
    }

    #[test]
    fn empty_game_setting_is_no_setting() {
        let mut cfg = Map::new();
        cfg.insert(KEY_GAME.to_string(), Value::String(String::new()));
        assert!(game_setting(&cfg).is_none());
    }
}
