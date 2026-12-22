//! Files the game keeps twice. Much of a character is on the disc as `char/..` and again
//! as `aram/char/..`, in the block the game loads into sound memory. Where both hold the
//! same bytes, a change belongs in both, so the editor replaces and restores them together.

use anyhow::Result;

use crate::index::Entry;
use crate::store::Store;

const ARAM: &str = "aram/";

/// The other entries that hold exactly the same file as `e` under its other path.
pub fn copies_of(st: &Store, e: &Entry) -> Result<Vec<u64>> {
    let Some(path) = st.paths.get(&e.id) else {
        return Ok(Vec::new());
    };
    let other = match path.strip_prefix(ARAM) {
        Some(p) => p.to_string(),
        None => format!("{ARAM}{path}"),
    };
    let mut out = Vec::new();
    for (id, _) in st.paths.iter().filter(|(_, p)| **p == other) {
        let Some(&pos) = st.by_id.get(id) else {
            continue;
        };
        let c = &st.entries[pos];
        if c.size == e.size && *st.data(c)? == *st.data(e)? {
            out.push(*id);
        }
    }
    Ok(out)
}

/// Whether the entry is in the ARAM block, where a file can't outgrow its place.
pub fn in_aram(st: &Store, id: u64) -> bool {
    st.paths.get(&id).is_some_and(|p| p.starts_with(ARAM))
}
