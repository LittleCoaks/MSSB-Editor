//! An ISO of an extracted game: the folder's files, and the disc image's where the folder
//! has only part of the game.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};

use crate::builddisc::{self, Options};
use crate::cancel;
use crate::disc::OrigDisc;
use crate::game::Game;
use crate::music::tracks;

/// The folder that holds `game`'s extracted files, and `sys/` if it has one.
fn folder(game: &Game) -> Option<PathBuf> {
    let files = game.files_dir.as_ref().filter(|d| d.is_dir())?;
    if files.file_name().is_some_and(|n| n == "files") {
        files.parent().map(Path::to_path_buf)
    } else {
        Some(files.clone())
    }
}

/// The folder when it holds everything on the disc, so that it is a game of its own.
pub fn whole(game: &Game) -> Option<PathBuf> {
    let root = folder(game)?;
    let disc = OrigDisc::open(&root).ok()?;
    let files = root.join("files");
    let all = disc.files.iter().all(|(_, p)| files.join(p).is_file());
    (all && game.files_dir.as_ref() == Some(&files)).then_some(root)
}

/// The custom music in the folder, which the disc has no files for.
pub fn custom_music(game: &Game) -> Vec<(String, PathBuf)> {
    let Some(files) = &game.files_dir else {
        return Vec::new();
    };
    let slots = tracks::custom_slots().into_iter();
    let folder = tracks::snd_dir(files);
    slots
        .map(|(name, _)| folder.join(name))
        .filter(|p| p.is_file())
        .filter_map(|p| {
            let on_disc = p.strip_prefix(files).ok()?.to_string_lossy();
            Some((on_disc.replace('\\', "/"), p.clone()))
        })
        .collect()
}

/// Writes `game`'s folder to `out` as an ISO. `progress` gets the bytes written and their
/// total. A build that fails or is stopped leaves a file that was at `out`.
pub fn write(game: &Game, out: &Path, progress: &mut dyn FnMut(u64, u64)) -> Result<u64> {
    if game.project() {
        bail!("a decomp folder's ISO is made by its build");
    }
    let Some(root) = folder(game) else {
        bail!("extract the game to a folder first: the disc image is its ISO until then");
    };
    let iso = |p: &Path| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("iso"));
    if !out.is_absolute() || !iso(out) {
        bail!("give the ISO's whole path, ending in .iso");
    }
    let dir = out.parent().unwrap_or(out);
    let dir = fs::canonicalize(dir).with_context(|| format!("no folder {}", dir.display()))?;
    if dir.starts_with(fs::canonicalize(&root)?) {
        // an image in there is taken for the original when the folder is opened
        bail!("save the ISO outside the game's own folder");
    }
    let original = game.iso.as_ref().and_then(|p| fs::canonicalize(p).ok());
    if original.is_some() && original == fs::canonicalize(out).ok() {
        bail!("that is the original disc image, which the editor still reads: use another name");
    }

    let (orig_dir, replacements) = match (whole(game), &game.iso) {
        (Some(root), _) => (root, Vec::new()),
        (None, Some(image)) => (image.clone(), over_image(game, image)?),
        (None, None) => bail!(
            "{} doesn't hold the whole game, and there is no disc image to take the rest from",
            root.display()
        ),
    };
    let disc = OrigDisc::open(&orig_dir)?;
    let known: BTreeSet<&str> = disc.files.iter().map(|(_, p)| p.as_str()).collect();
    let mut added = custom_music(game);
    added.retain(|(p, _)| !known.contains(p.as_str()));

    // renamed when it is whole
    let tmp = out.with_extension("part.iso");
    let options = Options {
        orig_dir,
        out: tmp.clone(),
        replacements,
        added,
        patches: Vec::new(),
        copy: false,
        header: None,
    };
    let written = builddisc::build_disc_with(&options, progress).and_then(|()| {
        cancel::check()?;
        fs::rename(&tmp, out).with_context(|| {
            format!(
                "can't replace {}: close the game if it is running",
                out.display()
            )
        })
    });
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written?;
    Ok(fs::metadata(out)?.len())
}

/// The folder's files that go in the place of the image's.
fn over_image(game: &Game, image: &Path) -> Result<Vec<(String, PathBuf)>> {
    let mut out = Vec::new();
    if let Some(dol) = game.dol_path() {
        out.push(("sys/main.dol".to_string(), dol));
    }
    let Some(files) = &game.files_dir else {
        return Ok(out);
    };
    for (_, p) in OrigDisc::open(image)?.files {
        let host = files.join(&p);
        if host.is_file() {
            out.push((format!("files/{p}"), host));
        }
    }
    Ok(out)
}
