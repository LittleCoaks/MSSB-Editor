//! The files a decomp folder adds to the game (see [`crate::added`]), as entries beside the
//! game's own, so every page can show them.

use std::fs;
use std::path::Path;

use anyhow::{anyhow, bail, Context, Result};
use sha1::{Digest, Sha1};

use super::{media, Store};
use crate::added::{self, Added, Source};
use crate::project::ProjectReplace;
use crate::{catalog, decomp, formats, index::Entry};

/// Ids of the entries for added files. A file's id comes from its name, so a link to it
/// still works after other files are added.
pub const ADDED_ID_BASE: u64 = 1_000_000;
/// The archive those entries say they are in.
pub const ARCHIVE: &str = "added";
/// The tag of a copy of one of the game's files, whose contents can't be changed.
pub const COPY_TAG: &str = "added:copy";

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
        let fi = formats::identify(&data)?;
        let mut e = Entry::new(id, 0, data.len() as u64, data.len() as u64, 0, 0, 0);
        e.archive = ARCHIVE.to_string();
        e.name = a.name.clone();
        if matches!(a.source, Source::Copy(_)) {
            e.tag = COPY_TAG.to_string();
        }
        media::describe(&mut e, &fi);
        e.label = a.name.rsplit('/').next().unwrap_or(&a.name).to_string();
        e.category = catalog::categorise(&e, Some(&fi), None);
        Ok(e)
    }

    /// An added file's contents, decompressed.
    pub(super) fn added_data(&self, a: &Added) -> Result<Vec<u8>> {
        match &a.source {
            Source::File { path, .. } => {
                fs::read(path).with_context(|| format!("can't read {}", path.display()))
            }
            Source::Copy(path) => {
                let e = self
                    .game_file(path)
                    .ok_or_else(|| anyhow!("the game has no file {path}"))?;
                // a copy is of the file on the disc, whatever was done to it in assets/
                match self.original(e)? {
                    Some(d) => Ok(d),
                    None => Ok(self.data(e)?.to_vec()),
                }
            }
        }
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
            bail!(
                "this is the game's own {path}, which a mod shouldn't hold. \
                 Open that file and use Make a copy instead"
            );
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

    /// Adds a copy of one of the game's files, and returns the copy's id.
    pub fn add_copy(&mut self, name: &str, of: u64) -> Result<u64> {
        let root = self.added_root()?;
        let path = match self.added.get(&of).map(|a| &a.source) {
            Some(Source::Copy(p)) => Some(p.clone()),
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
        let Source::File { path, .. } = &a.source else {
            bail!(
                "this is a copy of one of the game's files, so its contents can't be changed yet"
            );
        };
        if data.is_empty() {
            bail!("the new file is empty");
        }
        self.check_own(data)?;
        let (path, name) = (path.clone(), a.name.clone());
        let mut tmp = path.clone().into_os_string();
        tmp.push(".tmp");
        fs::write(&tmp, data)?;
        fs::rename(&tmp, &path)?;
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
