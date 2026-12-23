//! Port of zzzzdat/music/ (dtkadpcm, dolinfo, tracks, audioin, installer), and
//! of the functions in zzzzdat/music/__init__.py (game_root, set_game_root,
//! status, install, restore, backends) at the bottom of this file.

pub mod audioin;
pub mod dolinfo;
pub mod dtkadpcm;
pub mod installer;
pub mod tracks;

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Result;
use serde::Serialize;

use crate::game::{current_game, set_game, Layout};

pub use installer::InstallError;

/// One row of `status`: a stock track or a custom slot, and what is on disk.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TrackStatus {
    pub file: String,
    pub label: String,
    pub custom: bool,
    pub category: String,
    pub exists: bool,
    pub size: u64,
    pub seconds: f64,
    pub stock_size: Option<u32>,
    pub loop_end: Option<u32>,
    pub in_table: bool,
    pub modified: bool,
    pub has_backup: bool,
    pub mismatch: bool,
}

/// What `backends` reports.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Backends {
    /// Always true: the resampler is the Kaiser-sinc filter that the Python used
    /// numpy for. The field keeps the name the UI reads.
    pub numpy: bool,
    /// The compressed-audio decoders that work: "symphonia", then "ffmpeg".
    pub backends: Vec<&'static str>,
}

/// The writable game folder (files/ root with snd/my_snd_h), from the
/// editor's game setting. None when only an ISO is configured.
pub fn game_root() -> Option<PathBuf> {
    let g = current_game();
    let files = g.files_dir?;
    tracks::find_root(&files)
}

/// Point the editor at a game folder, checking that it holds the game's music.
pub fn set_game_root(path: &Path) -> Result<PathBuf> {
    let Some(root) = tracks::find_root(path) else {
        return Err(InstallError(format!(
            "{} does not contain snd/my_snd_h with the game's music",
            path.display()
        ))
        .into());
    };
    let g = current_game();
    let named_files = root.file_name() == Some(OsStr::new("files"));
    let parent = root
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| root.clone());
    match (g.layout, g.iso.clone()) {
        (Layout::Iso, Some(iso)) => {
            let files = if named_files { parent } else { root.clone() };
            set_game(&iso, Some(&files))?;
        }
        _ => {
            let target = if named_files && parent.join("sys").is_dir() {
                parent
            } else {
                root.clone()
            };
            set_game(&target, None)?;
        }
    }
    Ok(root)
}

/// Seconds of a track: whole frames at 48 kHz, rounded to 2 places as Python's
/// `round(x, 2)` does. 0 when the file is missing.
fn seconds_for(size: u64, exists: bool) -> f64 {
    if !exists {
        return 0.0;
    }
    let frames = (size / dtkadpcm::FRAME_BYTES as u64) * dtkadpcm::SAMPLES_PER_FRAME as u64;
    let secs = frames as f64 / f64::from(dtkadpcm::SAMPLE_RATE);
    format!("{secs:.2}").parse().unwrap_or(secs)
}

/// Whether a track isn't the original any more.
pub fn changed(root: &Path, name: &str) -> Result<bool> {
    let kept = installer::backup_path(root, name);
    let now = tracks::snd_dir(root).join(name);
    Ok(kept.is_file() && now.is_file() && !installer::files_equal(&kept, &now)?)
}

/// Every stock track, then every custom slot: (file name, label).
fn all_tracks() -> Vec<(String, String)> {
    tracks::STOCK_TRACKS
        .iter()
        .map(|(name, label)| (name.to_string(), label.to_string()))
        .chain(tracks::custom_slots())
        .collect()
}

/// The status of every stock track and custom slot under a game folder.
pub fn status(root: &Path) -> Result<Vec<TrackStatus>> {
    let table = dolinfo::read_table(root);
    let snd = tracks::snd_dir(root);
    let mut out = Vec::new();
    for (name, label) in all_tracks() {
        let p = snd.join(&name);
        let exists = p.is_file();
        let size = if exists { fs::metadata(&p)?.len() } else { 0 };
        let info = table.get(&name);
        let backup = installer::backup_path(root, &name).is_file();
        let modified = changed(root, &name)?;
        out.push(TrackStatus {
            custom: name.starts_with("custom_"),
            category: tracks::category(&name).to_string(),
            exists,
            size,
            seconds: seconds_for(size, exists),
            stock_size: info.and_then(|i| i.size),
            loop_end: info.and_then(|i| i.loop_end),
            in_table: info.is_some(),
            modified,
            has_backup: backup,
            mismatch: info.is_some_and(|i| exists && i.size.map(u64::from) != Some(size)),
            file: name,
            label,
        });
    }
    Ok(out)
}

/// The same rows as `status`, for a game with no extracted folder (a disc
/// image): {file name: size} of the .adp files on the disc, nothing
/// replaceable.
pub fn status_from_listing(files: &BTreeMap<String, u64>) -> Vec<TrackStatus> {
    all_tracks()
        .into_iter()
        .map(|(name, label)| {
            let exists = files.contains_key(&name);
            let size = files.get(&name).copied().unwrap_or(0);
            TrackStatus {
                custom: name.starts_with("custom_"),
                category: tracks::category(&name).to_string(),
                exists,
                size,
                seconds: seconds_for(size, exists),
                stock_size: None,
                loop_end: None,
                in_table: false,
                modified: false,
                has_backup: false,
                mismatch: false,
                file: name,
                label,
            }
        })
        .collect()
}

/// Encode an audio file into a track slot of the game folder.
pub fn install(
    audio_path: &Path,
    root: &Path,
    track: &str,
    progress: Option<&mut dyn FnMut(usize, usize)>,
    pad_to_stock: bool,
) -> Result<installer::InstallResult> {
    installer::install(audio_path, root, track, progress, true, pad_to_stock)
}

/// Put a track back to the stock file kept in its backup.
pub fn restore(root: &Path, track: &str) -> Result<()> {
    installer::restore_backup(root, track)
}

/// The decoders and resampler in use.
pub fn backends() -> Backends {
    Backends {
        numpy: true,
        backends: audioin::available_backends(),
    }
}
