//! Port of zzzzdat/stadiums.py: the seven parks with their file variants and props.
//!
//! The DOL table `StadiumFiles` (0x800EFBE8 in the US build; `layout` finds
//! it in the others) has 21 descriptors, three per stadium in the game's stadium
//! order. Some stadiums use three distinct files
//! (Mario Stadium), some two, some one file for all three slots. Every stadium
//! file is a section container: one or two big GeoPalettes (the park and its
//! sky dome), tiny placeholder meshes, per-section actors, a texture table and
//! 0x..4300 tables of float records (placement/collision data, not decoded).
//! Mario Stadium also has a props table (`StadiumPropFiles` in game.rel).
//!
//! TODO(port): needs store. `detail` (the per-park view: sky colour, model
//! rows, prop rows) reads models, sections, textures and banks through `Store`,
//! and is not ported yet. This module has the entry lookup and `summary`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use anyhow::Result;
use serde::Serialize;

use crate::catalog;
use crate::game::{Game, ARCHIVE_NAME};
use crate::index::{load_binaries, Entry};
use crate::layout::Layout;

/// Where the stadium table is in the DOL (the US address until `layout::use_layout`).
pub static STADIUM_VA: AtomicU64 = AtomicU64::new(0x800E_FBE8);
pub const SLOTS_PER_STADIUM: usize = 3;
/// In table order; identified from the rendered parks (lava arena, palace, jungle river, toy sign).
pub const NAMES: [&str; 7] = [
    "Mario Stadium",
    "Bowser Castle",
    "Wario Palace",
    "Yoshi Park",
    "Peach's Garden",
    "DK Jungle",
    "Toy Field",
];
/// Each park's prop pack, in the same order: the seven descriptors of game.rel's
/// `StadiumPropFiles` table (named by the decomp on the US disc; the packs' own
/// embedded names find them on the other builds). Waves for the stadium by the
/// sea, Bowser's parts, Chain Chomps and the sandstorm, Piranha Plants, the
/// garden's parts, barrels with the Klaptrap and the river, the toy parts.
pub const PROP_LABELS: [&str; 7] = [
    "sea00.gpc",
    "Parts01.gpc",
    "wanwan_00.gpc",
    "packun.gpc",
    "parts00_00.gpc",
    "taru00.gpc",
    "parts0600_00.gpc",
];

fn zzzz(entries: &[Entry]) -> impl Iterator<Item = &Entry> {
    entries.iter().filter(|e| e.archive == ARCHIVE_NAME)
}

/// The prop pack of each stadium, in `NAMES` order (None where not found).
pub fn prop_packs(entries: &[Entry]) -> Vec<Option<&Entry>> {
    let tbl: Vec<&Entry> = zzzz(entries)
        .filter(|e| catalog::table_of(e, None) == "StadiumPropFiles" && e.kind == "container")
        .collect();
    if tbl.len() == NAMES.len() {
        return tbl.into_iter().map(Some).collect();
    }
    let mut by_label: HashMap<&str, &Entry> = HashMap::new();
    for e in zzzz(entries) {
        if e.kind == "container"
            && PROP_LABELS.contains(&e.label.as_str())
            && !by_label.contains_key(e.label.as_str())
            && e.tag.is_empty()
        {
            by_label.insert(e.label.as_str(), e);
        }
    }
    PROP_LABELS
        .iter()
        .map(|lb| by_label.get(lb).copied())
        .collect()
}

/// The entry each of the 21 `StadiumFiles` descriptors points at (None where
/// no entry does). Lookup is by the `dol:.data:` reference of each entry; the
/// first entry to name an address keeps it.
fn slot_entries(entries: &[Entry]) -> Vec<Option<&Entry>> {
    let mut by_va: HashMap<u64, &Entry> = HashMap::new();
    for e in zzzz(entries) {
        for r in &e.refs {
            if let Some(rest) = r.strip_prefix("dol:.data:") {
                let head = rest.split(':').next().unwrap_or("");
                if let Some(va) = catalog::parse_hex(head.split(' ').next().unwrap_or("")) {
                    by_va.entry(va).or_insert(e);
                }
            }
        }
    }
    let base = STADIUM_VA.load(Relaxed);
    (0..NAMES.len() * SLOTS_PER_STADIUM)
        .map(|i| by_va.get(&(base + i as u64 * 16)).copied())
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StadiumFile {
    pub entry: u64,
    pub textures: u64,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StadiumSummary {
    pub id: usize,
    pub name: &'static str,
    pub files: Vec<StadiumFile>,
    pub thumb: Option<u64>,
}

/// One row per park: its distinct files, in slot order, and the first as thumbnail.
pub fn summary(entries: &[Entry]) -> Vec<StadiumSummary> {
    let slots = slot_entries(entries);
    NAMES
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let mut files: Vec<StadiumFile> = Vec::new();
            for e in slots[i * SLOTS_PER_STADIUM..(i + 1) * SLOTS_PER_STADIUM]
                .iter()
                .flatten()
            {
                if !files.iter().any(|f| f.entry == e.id) {
                    files.push(StadiumFile {
                        entry: e.id,
                        textures: e.ntex,
                        size: e.size,
                    });
                }
            }
            let thumb = files.first().map(|f| f.entry);
            StadiumSummary {
                id: i,
                name,
                files,
                thumb,
            }
        })
        .collect()
}

/// game.rel's `.data` section (empty when the game has no game.rel).
pub fn game_rel_data(game: &Game, layout: &Layout) -> Result<Vec<u8>> {
    for b in load_binaries(game, layout)? {
        if b.module == "game" {
            let (o, n) = b
                .sections
                .iter()
                .find(|s| s.name == ".data")
                .map_or((0, 0), |s| (s.offset, s.len));
            let end = o.saturating_add(n).min(b.data.len());
            let start = o.min(end);
            return Ok(b.data[start..end].to_vec());
        }
    }
    Ok(Vec::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_row_per_park_with_no_entries() {
        let _g = crate::layout::test_lock();
        let rows = summary(&[]);
        assert_eq!(rows.len(), 7);
        assert_eq!(rows[0].name, "Mario Stadium");
        assert!(rows.iter().all(|r| r.files.is_empty() && r.thumb.is_none()));
    }

    #[test]
    fn prop_packs_empty_without_entries() {
        let _g = crate::layout::test_lock();
        let packs = prop_packs(&[]);
        assert_eq!(packs.len(), 7);
        assert!(packs.iter().all(Option::is_none));
    }
}
