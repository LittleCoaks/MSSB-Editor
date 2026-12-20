//! Port of zzzzdat/music/tracks.py: the music track table for Mario Superstar
//! Baseball (GYQE01) and the custom slots.

use std::env;
use std::ffi::OsStr;
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::Serialize;

/// The track file name the game loads, with its friendly name, in the order a
/// modder finds most useful.
pub const STOCK_TRACKS: &[(&str, &str)] = &[
    ("mario_01_h.adp", "Mario Stadium"),
    ("koopa_h.adp", "Bowser's Castle"),
    ("wario_h.adp", "Wario's Palace"),
    ("yoshi_h.adp", "Yoshi Park"),
    ("peach_h.adp", "Peach's Garden"),
    ("donkey_h.adp", "DK Jungle"),
    ("toy_h.adp", "Toy Field"),
    ("replay_h.adp", "Replay"),
    ("result_h.adp", "Results"),
    ("cha_victry_h.adp", "Victory"),
    ("home_in_h.adp", "Home Run"),
    ("cha_s_roll_h.adp", "Staff Roll / Credits"),
    ("cha_end_jin_h.adp", "Ending Jingle"),
    ("cha_demo_h.adp", "Demo"),
    ("cha_map_h.adp", "Challenge Mode Map"),
    ("star_01_h.adp", "Star Chance"),
    ("star_03_h.adp", "Star Chance 2 (unused)"),
];

/// The ten `custom_NN_h.adp` slots, as (file name, label).
pub fn custom_slots() -> Vec<(String, String)> {
    (1..=10)
        .map(|i| {
            (
                format!("custom_{i:02}_h.adp"),
                format!("Custom Slot {i:02}"),
            )
        })
        .collect()
}

/// What kind of stream each stock file is, for labelling in menus.
pub const CATEGORIES: &[(&str, &str)] = &[
    ("mario_01_h.adp", "stadium music"),
    ("koopa_h.adp", "stadium music"),
    ("wario_h.adp", "stadium music"),
    ("yoshi_h.adp", "stadium music"),
    ("peach_h.adp", "stadium music"),
    ("donkey_h.adp", "stadium music"),
    ("toy_h.adp", "stadium music"),
    ("replay_h.adp", "music"),
    ("result_h.adp", "music"),
    ("cha_s_roll_h.adp", "music"),
    ("cha_demo_h.adp", "music"),
    ("cha_map_h.adp", "menu music"),
    ("cha_victry_h.adp", "jingle"),
    ("home_in_h.adp", "jingle"),
    ("cha_end_jin_h.adp", "jingle"),
    ("star_01_h.adp", "jingle"),
    ("star_03_h.adp", "jingle (unused)"),
];

pub const BACKUP_DIRNAME: &str = "_original_backup";

/// The folder under a game root that holds the streamed tracks.
pub fn snd_dir(root: &Path) -> PathBuf {
    root.join("snd").join("my_snd_h")
}

/// A dumped game root has snd/my_snd_h holding at least one stock track.
pub fn is_valid_root(root: &Path) -> bool {
    let d = snd_dir(root);
    if !d.is_dir() {
        return false;
    }
    STOCK_TRACKS.iter().any(|(name, _)| d.join(name).is_file())
}

/// Accept the root itself, its parent, or the snd/my_snd_h folder.
pub fn find_root(start: &Path) -> Option<PathBuf> {
    let start = abspath(start);
    if is_valid_root(&start) {
        return Some(start);
    }
    // user pointed at .../root/snd/my_snd_h or .../root/snd
    for up in [dirname(&start), dirname(&dirname(&start))] {
        if is_valid_root(&up) {
            return Some(up);
        }
    }
    // user pointed at a folder containing "root"
    let cand = start.join("root");
    if is_valid_root(&cand) {
        return Some(cand);
    }
    None
}

/// The label of a stock or custom track, or the file name itself.
pub fn describe(filename: &str) -> String {
    if let Some((_, label)) = STOCK_TRACKS.iter().find(|(name, _)| *name == filename) {
        return (*label).to_string();
    }
    if let Some((_, label)) = custom_slots()
        .into_iter()
        .find(|(name, _)| name == filename)
    {
        return label;
    }
    filename.to_string()
}

/// The category label shown in menus for a track file name.
pub fn category(filename: &str) -> &'static str {
    if filename.starts_with("custom_") {
        return "custom slot";
    }
    CATEGORIES
        .iter()
        .find(|(name, _)| *name == filename)
        .map(|(_, cat)| *cat)
        .unwrap_or("stream")
}

/// One custom slot: whether its file is there, and its size (0 when it is not).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SlotStatus {
    pub file: String,
    pub label: String,
    pub exists: bool,
    pub size: u64,
}

/// The ten custom slots under a game root.
pub fn slot_status(root: &Path) -> Vec<SlotStatus> {
    let d = snd_dir(root);
    custom_slots()
        .into_iter()
        .map(|(file, label)| {
            let p = d.join(&file);
            let exists = p.is_file();
            let size = if exists {
                fs::metadata(&p).map(|m| m.len()).unwrap_or(0)
            } else {
                0
            };
            SlotStatus {
                file,
                label,
                exists,
                size,
            }
        })
        .collect()
}

/// Python's `os.path.abspath`: a rooted path, with `.` and `..` removed.
fn abspath(p: &Path) -> PathBuf {
    if p.is_absolute() {
        normpath(p)
    } else {
        match env::current_dir() {
            Ok(cwd) => normpath(&cwd.join(p)),
            Err(_) => normpath(p),
        }
    }
}

/// Python's `os.path.dirname`: the parent, or the path itself at a root.
fn dirname(p: &Path) -> PathBuf {
    match p.parent() {
        Some(parent) => parent.to_path_buf(),
        None => p.to_path_buf(),
    }
}

/// Python's `os.path.normpath`: drop `.`, collapse `..` against the path before
/// it, keep leading `..` on a relative path, and return "." for nothing.
pub(crate) fn normpath(p: &Path) -> PathBuf {
    let mut base = PathBuf::new();
    let mut absolute = false;
    let mut parts: Vec<&OsStr> = Vec::new();
    let mut pending_parent = 0usize; // leading ".." on a relative path
    for comp in p.components() {
        match comp {
            Component::Prefix(_) => base.push(comp.as_os_str()),
            Component::RootDir => {
                base.push(comp.as_os_str());
                absolute = true;
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if parts.pop().is_none() && !absolute {
                    pending_parent += 1;
                }
            }
            Component::Normal(s) => parts.push(s),
        }
    }
    let mut out = base;
    for _ in 0..pending_parent {
        out.push("..");
    }
    for s in parts {
        out.push(s);
    }
    if out.as_os_str().is_empty() {
        return PathBuf::from(".");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normpath_collapses_like_python() {
        assert_eq!(
            normpath(Path::new("a/./b/../c")),
            PathBuf::from("a").join("c")
        );
        assert_eq!(normpath(Path::new("../a")), PathBuf::from("..").join("a"));
        assert_eq!(normpath(Path::new("")), PathBuf::from("."));
        assert_eq!(normpath(Path::new("a/..")), PathBuf::from("."));
    }

    #[test]
    fn labels_and_categories() {
        assert_eq!(describe("koopa_h.adp"), "Bowser's Castle");
        assert_eq!(describe("custom_03_h.adp"), "Custom Slot 03");
        assert_eq!(describe("nope.adp"), "nope.adp");
        assert_eq!(category("custom_01_h.adp"), "custom slot");
        assert_eq!(category("cha_map_h.adp"), "menu music");
        assert_eq!(category("unknown.adp"), "stream");
        assert_eq!(custom_slots().len(), 10);
    }
}
