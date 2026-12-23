//! The files a decomp folder adds to the game (see [`crate::added`]), as entries beside the
//! game's own, so every page can show them.

use std::path::Path;

use anyhow::{anyhow, bail, Result};
use sha1::{Digest, Sha1};

use super::{media, Store};
use crate::added::{self, Added, SoundEdit, Source};
use crate::edit::edit_error;
use crate::project::ProjectReplace;
use crate::{catalog, decomp, formats, index::Entry};

/// Ids of the entries for added files. A file's id comes from its name, so a link to it
/// still works after other files are added.
pub const ADDED_ID_BASE: u64 = 1_000_000;
/// The archive those entries say they are in.
pub const ARCHIVE: &str = "added";
/// The tag of a copy of one of the game's files, of which only the pictures can be changed.
pub const COPY_TAG: &str = "added:copy";
/// The tag of a file made from PNG pictures, which are changed one by one.
pub const PICTURES_TAG: &str = "added:pictures";
/// The tag of a sound group made from WAV files, which are changed one by one.
pub const SOUNDS_TAG: &str = "added:sounds";
/// The tag of a file the build makes, which can't be changed here. Its size is 0 until it is made.
pub const BUILT_TAG: &str = "added:built";
/// The tag of streamed music.
pub const STREAM_TAG: &str = "added:stream";

fn id_for(name: &str) -> u64 {
    let h = Sha1::digest(name.as_bytes());
    ADDED_ID_BASE + u64::from(u32::from_be_bytes([0, h[0], h[1], h[2]]))
}

impl Store {
    /// Whether files can be added to the open game.
    pub fn takes_added(&self) -> bool {
        self.project.is_some() && self.game.takes_disc()
    }

    /// Reads added/ again.
    pub fn refresh_added(&mut self) {
        let old: Vec<u64> = self.added.keys().copied().collect();
        self.entries.retain(|e| !old.contains(&e.id));
        self.paths.retain(|id, _| !old.contains(id));
        self.added.clear();
        self.added_problems.clear();
        self.reindex();
        for id in old {
            self.forget(id);
        }
        if !self.takes_added() {
            return;
        }
        let Some(root) = self.game.project_root().map(Path::to_path_buf) else {
            return;
        };
        let list = match added::load(&root, self.game.release.key) {
            Ok(l) => l.unwrap_or_default(),
            Err(e) => {
                self.added_problems.push(format!("{e:#}"));
                return;
            }
        };
        for a in list {
            let mut id = id_for(&a.name);
            while self.added.contains_key(&id) {
                id += 1;
            }
            match self.added_entry(id, &a) {
                Ok(e) => {
                    // an older picture of it can be of other data
                    self.forget(id);
                    self.paths
                        .insert(id, format!("{}/{}", added::FOLDER, a.name));
                    self.entries.push(e);
                    self.added.insert(id, a);
                }
                Err(e) => {
                    self.added_problems
                        .push(format!("{}/{}.toml: {e:#}", added::FOLDER, a.name))
                }
            }
        }
        self.reindex();
    }

    fn added_entry(&self, id: u64, a: &Added) -> Result<Entry> {
        let data = self.added_data(a)?;
        let fi = match a.source {
            Source::Stream(_) => {
                added::check_stream(&data)?;
                formats::dtk_info(data.len())
            }
            _ => formats::identify(&data)?,
        };
        let mut e = Entry::new(id, 0, data.len() as u64, data.len() as u64, 0, 0, 0);
        e.archive = ARCHIVE.to_string();
        e.name = a.name.clone();
        match a.source {
            Source::Copy { .. } => e.tag = COPY_TAG.to_string(),
            Source::Pictures { .. } => e.tag = PICTURES_TAG.to_string(),
            Source::Sounds { .. } => e.tag = SOUNDS_TAG.to_string(),
            Source::Stream(_) => e.tag = STREAM_TAG.to_string(),
            Source::Built { .. } => e.tag = BUILT_TAG.to_string(),
            Source::File { .. } => {}
        }
        media::describe(&mut e, &fi);
        e.label = a.name.rsplit('/').next().unwrap_or(&a.name).to_string();
        e.category = match a.source {
            Source::Stream(_) => "music".to_string(),
            Source::Sounds { .. } => "sounds".to_string(),
            _ => catalog::categorise(&e, Some(&fi), None),
        };
        Ok(e)
    }

    /// An added file's contents, decompressed. Nothing for one the build hasn't made yet.
    pub(super) fn added_data(&self, a: &Added) -> Result<Vec<u8>> {
        if a.built().is_some_and(|p| !p.is_file()) {
            return Ok(Vec::new());
        }
        a.source.contents(|path| {
            let e = self
                .game_file(path)
                .ok_or_else(|| anyhow!("the game has no file {path}"))?;
            // a copy is of the file on the disc, whatever was done to it in assets/
            match self.original(e)? {
                Some(d) => Ok(d),
                None => Ok(self.data(e)?.to_vec()),
            }
        })
    }

    /// One of the game's own files, by its path in assets/.
    pub fn game_file(&self, path: &str) -> Option<&Entry> {
        let p = self.project.as_ref()?;
        let id = p.paths.iter().find(|(_, x)| *x == path)?.0;
        self.by_id(*id).filter(|_| p.slots.contains_key(path))
    }

    /// Refuses data a mod can't hold: the game's own.
    fn check_own(&self, data: &[u8]) -> Result<()> {
        let sha: String = Sha1::digest(data)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let own = self.project.iter().flat_map(|p| &p.original);
        if let Some((path, _)) = own.into_iter().find(|(_, h)| **h == sha) {
            let instead = if path.ends_with(".adp") {
                "C code can play it from there"
            } else {
                "Open that file and use Make a copy instead"
            };
            bail!("this is the game's own {path}, which a mod shouldn't hold. {instead}");
        }
        Ok(())
    }

    fn added_root(&self) -> Result<&Path> {
        if !self.takes_added() {
            bail!("only a copy of mssb-dtk with your disc extracted can add files to the game");
        }
        self.game
            .project_root()
            .ok_or_else(|| anyhow!("not a decomp folder"))
    }

    fn added_file(&self, id: u64) -> Result<&Added> {
        self.added
            .get(&id)
            .ok_or_else(|| anyhow!("entry {id} is not an added file"))
    }

    /// Reads added/ again after a change, and gives C code the names that are there now.
    fn added_changed(&mut self, name: &str) -> Result<u64> {
        self.refresh_added();
        if let Some(root) = self.game.project_root() {
            // the build writes it too, so a failure here only leaves it old until then
            let _ = decomp::write_header(root, self.game.release);
        }
        let id = self.added.iter().find(|(_, a)| a.name == name);
        id.map(|(id, _)| *id)
            .ok_or_else(|| anyhow!("{}", self.added_problems.join("; ")))
    }

    /// Adds a file in the game's format, and returns its entry's id.
    pub fn add_file(&mut self, name: &str, data: &[u8]) -> Result<u64> {
        self.check_own(data)?;
        added::create(self.added_root()?, name, data)?;
        self.added_changed(name)
    }

    /// Adds a file made of one PNG picture, and returns its entry's id.
    pub fn add_picture(&mut self, name: &str, png: &[u8], format: u32) -> Result<u64> {
        added::create_picture(self.added_root()?, name, png, format)?;
        self.added_changed(name)
    }

    /// Adds streamed music, already in the game's format, and returns its entry's id.
    pub fn add_stream(&mut self, name: &str, adp: &[u8]) -> Result<u64> {
        self.check_own(adp)?;
        added::create_stream(self.added_root()?, name, adp)?;
        self.added_changed(name)
    }

    /// Adds a sound group with one sound, a WAV file, and returns its entry's id.
    pub fn add_sounds(&mut self, name: &str, wav: &[u8]) -> Result<u64> {
        added::create_sounds(self.added_root()?, name, self.game.release.key, wav)?;
        self.added_changed(name)
    }

    /// Whether an added file is a sound group made from WAV files.
    pub fn added_has_wavs(&self, id: u64) -> bool {
        let source = self.added.get(&id).map(|a| &a.source);
        matches!(source, Some(Source::Sounds { .. }))
    }

    /// Changes the sounds of an added group.
    pub fn edit_added_sounds(&mut self, id: u64, edit: SoundEdit) -> Result<u64> {
        let name = self.added_file(id)?.name.clone();
        added::edit_sounds(self.added_root()?, &name, self.game.release.key, edit)?;
        self.added_changed(&name)
    }

    /// Whether an added file is streamed music.
    pub fn added_is_stream(&self, id: u64) -> bool {
        self.added.get(&id).is_some_and(|a| a.stream().is_some())
    }

    /// Whether texture pictures of an added file are PNG files in added/.
    pub fn added_has_pngs(&self, id: u64) -> bool {
        let source = self.added.get(&id).map(|a| &a.source);
        matches!(source, Some(Source::Copy { .. } | Source::Pictures { .. }))
    }

    /// Changes texture `n` of a copy or of a file made from pictures. For a copy, None gives it
    /// the game's own picture again.
    pub fn set_added_picture(
        &mut self,
        id: u64,
        n: usize,
        png: Option<&[u8]>,
    ) -> Result<ProjectReplace> {
        let a = self.added_file(id)?;
        let name = a.name.clone();
        let root = self.added_root()?.to_path_buf();
        match (&a.source, png) {
            (Source::Copy { .. }, _) => {
                added::set_copy_picture(&root, &name, self.game.release.key, n, png)?
            }
            (Source::Pictures { files, .. }, Some(png)) => {
                let file = files.get(n).ok_or_else(|| anyhow!("no picture {n}"))?;
                added::write_over(file, png)?;
            }
            _ => bail!("this file has no pictures of its own to change"),
        }
        self.added_changed(&name)?;
        let path = match self.added.get(&id).map(|a| &a.source) {
            Some(Source::Copy { pictures, .. }) => {
                pictures.iter().find(|p| p.0 == n).map(|p| p.1.clone())
            }
            Some(Source::Pictures { files, .. }) => files.get(n).cloned(),
            _ => None,
        };
        let path = path.unwrap_or_else(|| root.join(added::FOLDER).join(format!("{name}.toml")));
        let shown = path.strip_prefix(&root).unwrap_or(&path);
        Ok(ProjectReplace {
            ok: true,
            path: shown.to_string_lossy().replace('\\', "/"),
            size: png.map_or(0, |p| p.len() as u64),
            note: crate::project::SAVED_NOTE.to_string(),
        })
    }

    /// Adds a copy of one of the game's files, and returns the copy's id.
    pub fn add_copy(&mut self, name: &str, of: u64) -> Result<u64> {
        let root = self.added_root()?;
        let path = match self.added.get(&of).map(|a| &a.source) {
            Some(Source::Copy { path, .. }) => Some(path.clone()),
            Some(_) => None,
            None => self.paths.get(&of).cloned(),
        };
        let path = path
            .filter(|p| self.game_file(p).is_some())
            .ok_or_else(|| anyhow!("only the game's own files can be copied"))?;
        added::create_copy(root, name, &path)?;
        self.added_changed(name)
    }

    /// Replaces an added file's data.
    pub fn replace_added(&mut self, id: u64, data: &[u8]) -> Result<ProjectReplace> {
        let a = self.added_file(id)?;
        let path =
            match &a.source {
                Source::File { path, .. } => path,
                Source::Stream(path) => {
                    added::check_stream(data)?;
                    path
                }
                Source::Copy { .. } => return edit_error(
                    "this is a copy of one of the game's files: only its pictures can be changed",
                ),
                Source::Built { .. } => {
                    return edit_error(
                        "the build makes this file: change what it is made from, then build again",
                    )
                }
                Source::Sounds { .. } => {
                    return edit_error("this file is made from sounds: replace them one by one")
                }
                Source::Pictures { .. } => {
                    return edit_error("this file is made from pictures: replace them instead")
                }
            };
        if data.is_empty() {
            bail!("the new file is empty");
        }
        self.check_own(data)?;
        let (path, name) = (path.clone(), a.name.clone());
        added::write_over(&path, data)?;
        self.added_changed(&name)?;
        let root = self.added_root()?;
        let shown = path.strip_prefix(root).unwrap_or(&path);
        Ok(ProjectReplace {
            ok: true,
            path: shown.to_string_lossy().replace('\\', "/"),
            size: data.len() as u64,
            note: crate::project::SAVED_NOTE.to_string(),
        })
    }

    /// Gives an added file another name, and returns its new id.
    pub fn rename_added(&mut self, id: u64, new: &str) -> Result<u64> {
        let name = self.added_file(id)?.name.clone();
        added::rename(self.added_root()?, &name, new)?;
        self.added_changed(new)
    }

    /// Deletes an added file from the folder.
    pub fn remove_added(&mut self, id: u64) -> Result<()> {
        let name = self.added_file(id)?.name.clone();
        added::remove(self.added_root()?, &name)?;
        self.added_changed(&name).ok();
        Ok(())
    }
}
