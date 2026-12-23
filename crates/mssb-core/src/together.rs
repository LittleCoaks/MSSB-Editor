//! Files that change together.
//!
//! A character's colours share one model. In the ARAM chunk that is the first colour's
//! `model.dat`, and each other colour has only a `textures.dat` the game lays over the
//! model's own textures. On the disc every colour has a whole `model.dat`, which the game
//! uses for its size alone. So two things follow a change to one of them:
//!
//! - A colour's `textures.dat` and the textures in its own `model.dat` are the same, and
//!   stay the same.
//! - When textures get larger, the first colour's model needs that much room for them, and
//!   then every colour's `model.dat` has to be as large as that model. They are filled up
//!   with zeros, which the game never reads.
//!
//! [`plan`] works out the whole set. A file that was only filled up goes back to its
//! original when nothing needs the room any more.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use anyhow::{anyhow, Result};

use crate::buffers::{refusal, textures_room, Files, Kind, Rule};
use crate::copies::copies_of;
use crate::edit::edit_error;
use crate::formats::identify;
use crate::rebase::rebuild_container;
use crate::store::Store;

type Data = Arc<Vec<u8>>;

/// What to do with one file: write this, or put its original back.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    Write(Data),
    Restore,
}

/// Where a model's textures are: its first section.
fn textures_at(model: &[u8]) -> Option<usize> {
    let b = model.first_chunk::<4>()?;
    Some(u32::from_be_bytes(*b) as usize)
}

/// The model's textures.
fn textures(model: &[u8]) -> Option<&[u8]> {
    let at = textures_at(model)?;
    model.get(at..at.checked_add(textures_room(model))?)
}

/// The model with `tex` as its textures.
fn with_textures(model: &[u8], tex: Vec<u8>) -> Result<Vec<u8>> {
    let fi = identify(model)?;
    let n = textures_at(model)
        .and_then(|at| fi.sections.iter().find(|s| s.offset == at))
        .ok_or_else(|| anyhow!("the model's textures were not found"))?
        .index;
    rebuild_container(model, &fi.sections, &HashMap::from([(n, tex)]))
}

/// The model with room for `room` bytes of textures.
fn with_room(model: &[u8], room: usize) -> Result<Vec<u8>> {
    let mut tex = textures(model)
        .ok_or_else(|| anyhow!("the model's textures were not found"))?
        .to_vec();
    if tex.len() >= room {
        return Ok(model.to_vec());
    }
    tex.resize(room, 0);
    with_textures(model, tex)
}

/// Whether `long` is `short` and then zeros.
fn filled_up(short: &[u8], long: &[u8]) -> bool {
    long.strip_prefix(short)
        .is_some_and(|rest| rest.iter().all(|&b| b == 0))
}

/// Whether `now` is `orig` made larger and nothing else.
fn only_larger(orig: &[u8], now: &[u8]) -> bool {
    if now.len() < orig.len() {
        return false;
    }
    let room = textures_room(now);
    filled_up(orig, now)
        || (room > textures_room(orig)
            && room < now.len()
            && with_room(orig, room).is_ok_and(|b| filled_up(&b, now)))
}

/// The files' contents before any edit, read once.
struct Originals<'a> {
    st: &'a Store,
    modified: BTreeSet<u64>,
    read: BTreeMap<u64, Data>,
}

impl Originals<'_> {
    /// `None` when the file is as it was.
    fn get(&mut self, id: u64) -> Result<Option<Data>> {
        if !self.modified.contains(&id) {
            return Ok(None);
        }
        if let Some(d) = self.read.get(&id) {
            return Ok(Some(d.clone()));
        }
        let Some(d) = self.st.original(self.st.get(&id.to_string())?)? else {
            return Ok(None);
        };
        let d = Arc::new(d);
        self.read.insert(id, d.clone());
        Ok(Some(d))
    }

    /// `data` without the room it was only given for others.
    fn trimmed(&mut self, id: u64, data: Data) -> Result<Data> {
        Ok(match self.get(id)? {
            Some(o) if only_larger(&o, &data) => o,
            _ => data,
        })
    }
}

/// Every file that has to change for `asked`, and how. The ones asked for are all in it.
/// An error when the game has no room for the change.
pub fn plan(st: &Store, asked: &BTreeMap<u64, Change>) -> Result<BTreeMap<u64, Change>> {
    let none = BTreeMap::new();
    let files = Files::new(st, &none)?;
    let colours = files.colours();

    // every file a rule ties to one of these
    let mut ids: BTreeSet<u64> = asked.keys().copied().collect();
    loop {
        let about: Vec<u64> = ids.iter().copied().collect();
        let mut all = ids.clone();
        all.extend(files.rules(&about)?.into_values().flat_map(|r| r.files));
        for &(t, d) in &colours {
            if all.contains(&t) || all.contains(&d) {
                all.extend([t, d]);
            }
        }
        if all.len() == ids.len() {
            break;
        }
        ids = all;
    }
    if ids.len() == asked.len()
        && files
            .rules(&ids.iter().copied().collect::<Vec<_>>())?
            .is_empty()
    {
        return Ok(asked.clone());
    }

    let mut orig = Originals {
        st,
        modified: st.modified_ids()?.into_iter().collect(),
        read: BTreeMap::new(),
    };
    let mut new: BTreeMap<u64, Data> = BTreeMap::new();
    for &id in &ids {
        let now = files.data(id)?;
        let data = match asked.get(&id) {
            Some(Change::Write(d)) => d.clone(),
            Some(Change::Restore) => orig.get(id)?.unwrap_or(now),
            None => orig.trimmed(id, now)?,
        };
        new.insert(id, data);
    }

    for &(t, d) in &colours {
        let (Some(tex), Some(model)) = (new.get(&t).cloned(), new.get(&d).cloned()) else {
            continue;
        };
        // two that an older version changed apart stay apart
        let same = textures(&files.data(d)?) == Some(files.data(t)?.as_slice());
        let own = textures(&model).ok_or_else(|| anyhow!("the model's textures were not found"))?;
        if own == tex.as_slice() || asked.contains_key(&t) == asked.contains_key(&d) {
            continue;
        }
        if asked.contains_key(&d) && (same || !orig.modified.contains(&t)) {
            let own = orig.trimmed(t, Arc::new(own.to_vec()))?;
            new.insert(t, own);
        } else if asked.contains_key(&t) && (same || !orig.modified.contains(&d)) {
            let whole = with_textures(&model, tex.to_vec())?;
            let whole = orig.trimmed(d, Arc::new(whole))?;
            new.insert(d, whole);
        }
    }

    // what the game had too little memory for already is left as it is
    let about: Vec<u64> = ids.iter().copied().collect();
    let mut first = BTreeMap::new();
    for &id in &ids {
        if let Some(o) = orig.get(id)? {
            first.insert(id, o);
        }
    }
    let first = files.with(&first).rules(&about)?;
    let before = files.rules(&about)?;
    let edited = new.clone();
    loop {
        let after = files.with(&new).rules(&about)?;
        let broken = after.iter().find(|(k, r)| {
            let mut was = first.get(k).map_or(0, Rule::over);
            if r.kind == Kind::Fixed {
                was = was.max(before.get(k).map_or(0, Rule::over));
            }
            r.over() > was
        });
        let Some((_, r)) = broken else {
            break;
        };
        if r.kind == Kind::Fixed {
            return edit_error(refusal(st, r));
        }
        let old = new.get(&r.by).cloned();
        let old = old.ok_or_else(|| anyhow!(refusal(st, r)))?;
        let mut larger = match r.kind {
            Kind::Textures => with_room(&old, r.need)?,
            _ => old.to_vec(),
        };
        if r.kind == Kind::File {
            larger.resize(r.need, 0);
        }
        if larger == *old {
            return edit_error(refusal(st, r));
        }
        let larger = Arc::new(larger);
        // its second copy stays the same as it
        for c in copies_of(st, st.get(&r.by.to_string())?)? {
            if new.get(&c).is_some_and(|d| *d == old) {
                new.insert(c, larger.clone());
            }
        }
        new.insert(r.by, larger);
    }

    let mut out = BTreeMap::new();
    for (id, data) in new {
        let was = orig.get(id)?;
        let back = was.is_some_and(|o| o == data);
        let same = files.data(id)? == data;
        let change = match asked.get(&id) {
            Some(Change::Restore) if back || (same && !orig.modified.contains(&id)) => {
                Change::Restore
            }
            // nothing would happen: it is only larger, for another file
            Some(Change::Restore) if same => {
                let mut why = String::new();
                for (&i, d) in edited.iter().filter(|(i, _)| **i != id) {
                    if orig.get(i)?.is_some_and(|o| o != *d) {
                        why = st.paths.get(&i).cloned().unwrap_or_default();
                        break;
                    }
                }
                return edit_error(format!(
                    "this file is only larger to make room for {why}. Restore that one, and this \
                     one goes back with it"
                ));
            }
            None if same => continue,
            None if back => Change::Restore,
            _ => Change::Write(data),
        };
        out.insert(id, change);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zeros_after_a_file_are_no_change() {
        assert!(only_larger(b"abc", b"abc"));
        assert!(only_larger(b"abc", b"abc\0\0"));
        assert!(!only_larger(b"abc", b"abc\0x"));
        assert!(!only_larger(b"abc", b"abd\0"));
        assert!(!only_larger(b"abc", b"ab"));
    }
}
