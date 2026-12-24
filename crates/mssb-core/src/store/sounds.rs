//! Replacing sounds: which files a new sample changes, and what they become.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use anyhow::{anyhow, Result};

use super::Store;
use crate::edit::edit_error;
use crate::index::Entry;
use crate::project::editor_for;
use crate::soundedit::{self, RawSample};

/// What to do with one file.
#[derive(Debug, Clone, PartialEq)]
pub enum FileChange {
    Write(Vec<u8>),
    /// Every sound in it is the original again.
    Restore,
}

impl Store {
    /// An entry's file before the first change, or `None` when it wasn't changed.
    pub fn original(&self, e: &Entry) -> Result<Option<Vec<u8>>> {
        if !self.game.writable() {
            return Ok(None);
        }
        editor_for(&self.game, self.paths.clone())?.original(e)
    }

    /// The id of an entry's `n`th sample.
    pub fn sample_id(&self, e: &Entry, n: usize) -> Result<u16> {
        self.info(e)?
            .musyx
            .as_ref()
            .and_then(|g| g.samples.get(n))
            .map(|s| s.id)
            .ok_or_else(|| anyhow!("entry {} has no sample {n}", e.id))
    }

    /// The entry's sample `id` as it is now.
    pub fn raw_sample(&self, e: &Entry, id: u16) -> Result<RawSample> {
        soundedit::samples(&self.data(e)?)?
            .remove(&id)
            .ok_or_else(|| anyhow!("entry {} has no sample {id}", e.id))
    }

    /// The numbers of the entry's samples that were replaced.
    pub fn changed_samples(&self, e: &Entry) -> Result<Vec<usize>> {
        let Some(original) = self.original(e)? else {
            return Ok(Vec::new());
        };
        let (old, now) = (
            soundedit::samples(&original)?,
            soundedit::samples(&self.data(e)?)?,
        );
        let fi = self.info(e)?;
        let all = fi.musyx.as_ref().map_or(&[][..], |g| &g.samples);
        Ok((0..all.len())
            .filter(|&n| old.get(&all[n].id) != now.get(&all[n].id))
            .collect())
    }

    fn sound_groups(&self) -> Vec<&Entry> {
        self.zzzz_entries()
            .into_iter()
            .filter(|e| e.kind == "musyx")
            .collect()
    }

    /// How much audio memory is left in the fullest scene with the sounds as they are now, and
    /// which scene that is.
    pub fn audio_memory_left(&self) -> Result<(u64, &'static str)> {
        let groups = self.sound_groups();
        let uses = groups.iter().map(|e| soundedit::memory_use(&self.data(e)?));
        Ok(soundedit::memory_left(&uses.collect::<Result<Vec<_>>>()?))
    }

    /// What every file with one of these samples becomes, or an error when the
    /// game would have no room for them. The game takes a sample from whichever
    /// group it loads first, so all of them change.
    pub fn sound_changes(&self, new: &BTreeMap<u16, RawSample>) -> Result<Vec<(u64, FileChange)>> {
        self.with_sounds(new, false)
    }

    fn with_sounds(
        &self,
        new: &BTreeMap<u16, RawSample>,
        restoring: bool,
    ) -> Result<Vec<(u64, FileChange)>> {
        let mut out = Vec::new();
        let (mut original, mut before, mut after) = (Vec::new(), Vec::new(), Vec::new());
        for e in self.sound_groups() {
            let now = self.data(e)?;
            let first = self.original(e)?;
            let was = first.as_deref().unwrap_or(&now);
            original.push(soundedit::memory_use(was)?);
            let here = soundedit::memory_use(&now)?;
            let have: BTreeSet<u16> = soundedit::samples(&now)?.into_keys().collect();
            let mine: BTreeMap<u16, RawSample> = new
                .iter()
                .filter(|(id, _)| have.contains(id))
                .map(|(id, s)| (*id, s.clone()))
                .collect();
            let data = if mine.is_empty() {
                None
            } else {
                Some(soundedit::with_samples(&now, &mine)?).filter(|d| *d != *now)
            };
            after.push(match &data {
                Some(d) => soundedit::memory_use(d)?,
                None => here.clone(),
            });
            before.push(here);
            if let Some(d) = data {
                let change = if first.as_ref() == Some(&d) {
                    FileChange::Restore
                } else {
                    FileChange::Write(d)
                };
                out.push((e.id, change));
            }
        }
        soundedit::check_memory(&original, &before, &after, restoring)?;
        Ok(out)
    }

    /// What putting the original of these samples back changes.
    pub fn sound_restores(&self, e: &Entry, ids: &[u16]) -> Result<Vec<(u64, FileChange)>> {
        let Some(original) = self.original(e)? else {
            return edit_error("nothing to restore for this sound");
        };
        let mut old = soundedit::samples(&original)?;
        old.retain(|id, _| ids.contains(id));
        self.with_sounds(&old, true)
    }

    /// The bytes an entry holds now, for putting back.
    pub fn bytes(&self, id: u64) -> Result<Arc<Vec<u8>>> {
        self.data(self.get(&id.to_string())?)
    }
}
