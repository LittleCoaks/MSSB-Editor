//! Writes changes to the game's files: all the files that go together, or none.

use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::{anyhow, Result};

use crate::copies::{copies_of, in_aram};
use crate::index::Entry;
use crate::park_size;
use crate::project::{editor_for, Replaced};
use crate::store::Store;
use crate::together::{plan, Change};

/// Each changed file, and where it went. One that was put back has nothing there.
pub type Done = Vec<(u64, Option<Replaced>)>;

/// Puts the changed entry in the store.
fn store_entry(st: &mut Store, id: u64, changed: Entry) {
    if let Some(&pos) = st.by_id.get(&id) {
        st.entries[pos] = changed;
    }
}

/// Writes `data` as one entry's file and refreshes what is cached of it.
fn replace_one(st: &mut Store, id: u64, data: &[u8]) -> Result<Replaced> {
    if st.added.contains_key(&id) {
        return st.replace_added(id, data).map(Replaced::Project);
    }
    let mut changed = st.get(&id.to_string())?.clone();
    let r = editor_for(&st.game, st.paths.clone())?.replace(&mut changed, data);
    // even a refused change can have moved the files after the ARAM chunk
    st.follow_chunk()?;
    let r = r?;
    store_entry(st, id, changed);
    st.forget(id);
    Ok(r)
}

fn restore_one(st: &mut Store, id: u64) -> Result<()> {
    let mut changed = st.get(&id.to_string())?.clone();
    let r = editor_for(&st.game, st.paths.clone())?.restore(&mut changed);
    st.follow_chunk()?;
    r?;
    store_entry(st, id, changed);
    st.forget(id);
    Ok(())
}

/// Replaces files, each together with its identical copies.
pub fn replace_all(st: &mut Store, new: &[(u64, Vec<u8>)]) -> Result<Done> {
    let mut changes = BTreeMap::new();
    for (id, data) in new {
        let data = Arc::new(data.clone());
        for i in copies_of(st, st.get(&id.to_string())?)? {
            changes.insert(i, Change::Write(data.clone()));
        }
        changes.insert(*id, Change::Write(data));
    }
    change_all(st, &changes)
}

/// Replaces one file and its identical copies.
pub fn replace(st: &mut Store, id: u64, data: &[u8]) -> Result<(Replaced, Done)> {
    let done = replace_all(st, &[(id, data.to_vec())])?;
    let own = done.iter().find(|(i, _)| *i == id);
    let own = own.and_then(|(_, r)| r.clone());
    let own = own.ok_or_else(|| anyhow!("entry {id} was not replaced"))?;
    Ok((own, done))
}

/// Puts the original of a file back, and those of the copies that were changed along with it.
pub fn restore(st: &mut Store, id: u64) -> Result<Done> {
    let modified = st.modified_ids()?;
    let mut ids = copies_of(st, st.get(&id.to_string())?)?;
    ids.retain(|i| modified.contains(i));
    ids.push(id);
    let changes = ids.into_iter().map(|i| (i, Change::Restore)).collect();
    change_all(st, &changes)
}

/// Changes every file and the ones that go with them (`together.rs`), or none when one of
/// them can't be.
pub fn change_all(st: &mut Store, changes: &BTreeMap<u64, Change>) -> Result<Done> {
    let mut changes: Vec<(u64, Change)> = plan(st, changes)?.into_iter().collect();
    // a file in ARAM can only grow so far, so those go first and refuse before the others
    // are written
    changes.sort_by_key(|(i, _)| !in_aram(st, *i));
    let written = changes.iter().filter_map(|(i, c)| match c {
        Change::Write(data) => Some((*i, data.clone())),
        Change::Restore => None,
    });
    park_size::check(st, &written.collect())?;
    let modified = st.modified_ids()?;
    let mut done: Vec<(u64, Arc<Vec<u8>>)> = Vec::new();
    let mut results = Vec::new();
    for (i, change) in &changes {
        let i = *i;
        let before = st.bytes(i)?;
        let made = match change {
            Change::Write(data) => replace_one(st, i, data.as_slice()).map(Some),
            Change::Restore => restore_one(st, i).map(|()| None),
        };
        match made {
            Ok(r) => results.push((i, r)),
            Err(e) => {
                // every one is put back, whatever happens to the others
                let mut back = Ok(());
                for (k, old) in done {
                    let r = if modified.contains(&k) {
                        replace_one(st, k, &old).map(|_| ())
                    } else {
                        restore_one(st, k)
                    };
                    back = back.and(r);
                }
                return Err(match back {
                    Ok(()) => e,
                    Err(b) => e.context(format!("a copy could not be put back: {b:#}")),
                });
            }
        }
        done.push((i, before));
    }
    Ok(results)
}
