//! Port of zzzzdat/names.py: a canonical path-like name for every entry.
//!
//! `<domain>/<subject>/<role>`.
//!
//! The game has no file names for its assets, only descriptor tables, so a file
//! is named after the table slot that points at it: `CharacterFiles[11][0]` is
//! `char/waluigi/model`. The roles of the character tables come from `chars`
//! (the animation tracks keep the development file names debug.rel lists for
//! them: motb, motr, motf...). Everything else is named after the asset name
//! embedded in it, under a domain taken from its category. Unreferenced files
//! take the name of the referenced file they copy or feed.
//!
//! Paths are lowercase, unique within an index, and do not depend on the build:
//! they are made of table positions and embedded names, never of offsets, except
//! for the files nothing identifies.
//!
//! Those are the editor's own names. Where mssb-dtk's asset list names a file
//! (`assetlist`: the decomp decides the names, and a decomp folder's `assets/`
//! uses them), its path wins: [`asset_paths`] maps each editor name to the list's
//! through the shipped American index, so a replaced file keeps its name and the
//! other builds borrow the American names. The disc's own files keep their disc
//! path (`snd/...`), as in `assets/`.
//!
//! Deliberate difference from Python: `asset_paths` returns the error that
//! Python would raise for a missing or unreadable list or index; a missing list
//! or index is an empty map, as in Python.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use anyhow::Result;

use crate::assetlist;
use crate::catalog;
use crate::chars;
use crate::config;
use crate::game::ARCHIVE_NAME;
use crate::index::{load_index, load_meta, Entry};
use crate::layout;
use crate::twins;

const ITEM_ROLES: [&str; 7] = [
    "hand_l",
    "hand_r",
    "glove_l",
    "glove_r",
    "handpose_batting",
    "handpose_pitching",
    "handpose_catching",
];
const HAND_ROLES: [&str; 6] = [
    "hand_l_batting",
    "hand_r_batting",
    "glove_l",
    "glove_r",
    "hand_l_pitching",
    "hand_r_pitching",
];
/// Category -> the domain its names start with.
const DOMAINS: [(&str, &str); 20] = [
    ("stadium", "stadium"),
    ("stadium props", "stadium/props"),
    ("prop model", "prop"),
    ("hand model", "hand"),
    ("glove model", "glove"),
    ("character model", "char"),
    ("texture set", "char"),
    ("textures", "tex"),
    ("sound effects", "audio"),
    ("instrument bank", "audio"),
    ("sound bank", "audio"),
    ("sequenced music", "audio"),
    ("text", "text"),
    ("movie", "movie"),
    ("code module", "code"),
    ("game data", "data"),
    ("camera data", "data"),
    ("animation", "anim"),
    ("hand-pose track", "handpose"),
    ("data", "data"),
];
const SOURCE_CATEGORIES: [(&str, &str); 7] = [
    ("b", "batting"),
    ("r", "running"),
    ("p", "pitching"),
    ("f", "fielding"),
    ("c", "catching"),
    ("e", "reaction"),
    ("o", "misc"),
];

/// Python's `re.sub(r"[^a-z0-9]+", "_", s.lower()).strip("_")`.
pub fn slug(s: &str) -> String {
    let mut out = String::new();
    let mut in_run = false;
    for c in s.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            out.push(c);
            in_run = false;
        } else if !in_run {
            out.push('_');
            in_run = true;
        }
    }
    out.trim_matches('_').to_string()
}

/// Python's `s.rsplit(".", 1)[0]`.
fn drop_extension(s: &str) -> &str {
    s.rsplit_once('.').map_or(s, |(a, _)| a)
}

fn classify(refs: &[String]) -> Option<chars::Classification> {
    chars::classify_entry(refs).ok().flatten()
}

/// The address of an entry's first `dol:` reference, if it has one.
fn dol_address(e: &Entry) -> Option<u64> {
    let r = e.refs.first()?;
    catalog::parse_hex(r.split(':').nth(2)?.split(' ').next()?)
}

fn character_path(c: &chars::Classification) -> String {
    let who = match c.character {
        Some(ch) => format!("char/{}", slug(ch)),
        None => "char/shared".to_string(),
    };
    let i = c.index;
    if c.table == "subfiles" {
        let t = c.track.unwrap_or(0);
        let tail = match t {
            0 => "model".to_string(),
            1 => "model_lod".to_string(),
            _ => format!("anim_{}", chars::TRACK_FILES[t]),
        };
        return format!("{who}/{tail}");
    }
    if c.table == "hands" {
        return format!("{who}/{}", HAND_ROLES[i % 6]);
    }
    if i < chars::MODELS {
        return format!("{who}/aram_model");
    }
    if i < chars::ITEMS_BASE {
        return format!("{who}/aram_textures");
    }
    if i < chars::RIGS_BASE {
        return format!("{who}/{}", ITEM_ROLES[(i - chars::ITEMS_BASE) % 7]);
    }
    if i < chars::SHARED_BASE {
        return format!("{who}/aram_rig");
    }
    format!(
        "char/shared/handpose_event_set_{:02}",
        i as i64 - chars::SHARED_BASE as i64
    )
}

/// The path an entry gets from its own table slot or embedded name.
fn own_path(e: &Entry) -> String {
    if let Some(c) = classify(&e.refs) {
        return character_path(&c);
    }
    if catalog::table_of(e, None) == "event-sets" {
        if let Some(va) = dol_address(e) {
            let n = (va as i64 - layout::current().event_copy_va as i64).div_euclid(16);
            return format!("char/shared/handpose_event_set_{n:02}_copy");
        }
    }
    let domain = DOMAINS
        .iter()
        .find(|(k, _)| *k == e.category)
        .map_or("data", |(_, v)| *v);
    if e.kind == "musyx" {
        if let Some(gid) = catalog::musyx_group_id(e) {
            return format!("audio/group_{gid:02}");
        }
    }
    // a community name says more than the embedded one (thirteen files embed "stadium0")
    let lab = if !e.label.is_empty() {
        e.label.clone()
    } else {
        e.names
            .iter()
            .find(|n| n.ends_with(".gpc") || n.ends_with(".tpl"))
            .cloned()
            .unwrap_or_default()
    };
    if !e.known.is_empty() {
        let name = e.known.replace("First Found ", "");
        let s: String = slug(drop_extension(&name)).chars().take(48).collect();
        return format!("{domain}/{}", s.trim_matches('_'));
    }
    if !lab.is_empty() {
        return format!("{domain}/{}", slug(drop_extension(&lab)));
    }
    String::new()
}

/// {entry id: the editor's own path} for a whole index.
pub fn editor_paths(entries: &[Entry]) -> BTreeMap<u64, String> {
    let by_id: HashMap<u64, &Entry> = entries.iter().map(|e| (e.id, e)).collect();
    let mut out: BTreeMap<u64, String> = BTreeMap::new();
    for e in entries {
        let tag: Vec<&str> = e.tag.split(':').collect();
        let mut p = String::new();
        if e.archive == "disc" {
            // a real file on the disc keeps its real path
            p = format!("disc/{}", drop_extension(&e.name).to_lowercase());
        } else if let (twins::TAG_50HZ, Some(t)) = (tag[0], by_id.get(&(e.twin as u64))) {
            p = format!("{}_50hz", own_path(t));
        } else if e.refs.first().is_some_and(|r| r.starts_with("scan:")) {
            let base = if e.twin >= 0 {
                by_id
                    .get(&(e.twin as u64))
                    .map(|t| own_path(t))
                    .unwrap_or_default()
            } else {
                String::new()
            };
            if tag[0] == "animsrc" {
                let who = match tag.get(1) {
                    Some(&"-") | None => "char/shared".to_string(),
                    Some(slot) => {
                        let name = slot
                            .parse::<usize>()
                            .ok()
                            .and_then(|s| chars::SLOT_NAMES.get(s))
                            .copied()
                            .unwrap_or("");
                        format!("char/{}", slug(name))
                    }
                };
                let cat = tag
                    .get(2)
                    .and_then(|k| SOURCE_CATEGORIES.iter().find(|(c, _)| c == k))
                    .map_or("misc", |(_, v)| *v);
                p = format!("unreferenced/{who}/animsrc_{cat}");
            } else if tag[0] == "proto" {
                let tail = match tag.get(1) {
                    Some(k) => {
                        let cat = SOURCE_CATEGORIES
                            .iter()
                            .find(|(c, _)| c == k)
                            .map_or("misc", |(_, v)| *v);
                        format!("anim_{cat}")
                    }
                    None if !e.label.is_empty() => slug(drop_extension(&e.label)),
                    None => e.kind.clone(),
                };
                p = format!("unreferenced/proto/{tail}");
            } else if !base.is_empty() {
                p = format!("unreferenced/{base}");
            } else {
                let own = own_path(e);
                if !own.is_empty() {
                    p = format!("unreferenced/{own}");
                }
            }
        } else if e.refs.is_empty() {
            // a cloned slot's own files: still in the archive, no longer loaded
            let own = own_path(e);
            p = if own.is_empty() {
                format!("displaced/{}_{:08x}", e.kind, e.offset)
            } else {
                format!("displaced/{own}")
            };
        } else {
            p = own_path(e);
        }
        if p.is_empty() {
            p = format!("unidentified/{}_{:08x}", e.kind, e.offset);
        }
        out.insert(e.id, p);
    }
    // the same embedded name in several files (stadium variants, shared hands):
    // number them in archive order
    let mut order: Vec<&Entry> = entries.iter().collect();
    order.sort_by_key(|e| (e.archive != ARCHIVE_NAME, e.offset));
    let mut seen: HashMap<String, usize> = HashMap::new();
    for e in order {
        let p = out[&e.id].clone();
        let n = seen.entry(p.clone()).or_insert(0);
        *n += 1;
        if *n > 1 {
            out.insert(e.id, format!("{p}_{n}"));
        }
    }
    out
}

type ListNames = Arc<BTreeMap<String, String>>;

/// {editor name: mssb-dtk's name} for the build being read, or the American one's when the
/// build has no list. Empty when there is no list or index at all.
fn list_names() -> Result<ListNames> {
    static CACHE: Mutex<BTreeMap<String, ListNames>> = Mutex::new(BTreeMap::new());
    let key = layout::current().key.clone();
    if let Some(v) = CACHE.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return Ok(v.clone());
    }
    let mut names = compute_list_names(&key)?;
    if names.is_empty() {
        names = compute_list_names(assetlist::LIST_VERSION)?;
    }
    let names = Arc::new(names);
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    Ok(cache.entry(key).or_insert(names).clone())
}

/// From the shipped index of the build `key`, whose offsets are the list's.
fn compute_list_names(key: &str) -> Result<BTreeMap<String, String>> {
    let files = assetlist::by_offset(key)?;
    let index = config::index_dir().join(format!("{key}.json"));
    if files.is_empty() || !index.exists() {
        return Ok(BTreeMap::new());
    }
    let mut us = load_index(&index)?;
    let runs = catalog::ref_runs(&us);
    for e in us.iter_mut() {
        if e.category.is_empty() {
            let cat = catalog::categorise(e, None, Some(&runs));
            e.category = cat;
        }
    }
    // the editor's names read the build's own tables
    let own_tables = load_meta(&index)
        .get("layout")
        .and_then(|v| serde_json::from_value::<layout::Layout>(v.clone()).ok())
        .unwrap_or_else(layout::Layout::us);
    let previous = layout::current();
    layout::use_layout(&own_tables);
    let own = editor_paths(&us);
    layout::use_layout(&previous);
    let mut out = BTreeMap::new();
    for e in &us {
        if let Some(f) = files.get(&e.offset) {
            if e.archive == ARCHIVE_NAME && f.disc_size == e.disc_size {
                if let Some(name) = own.get(&e.id) {
                    out.insert(name.clone(), f.path.clone());
                }
            }
        }
    }
    Ok(out)
}

/// {entry id: path} for a whole index: mssb-dtk's names where its list has
/// the file, the disc path for the disc's own files, else the editor's name.
pub fn asset_paths(entries: &[Entry]) -> Result<BTreeMap<u64, String>> {
    let own = editor_paths(entries);
    let to_list = list_names()?;
    let mut out: BTreeMap<u64, String> = BTreeMap::new();
    for e in entries {
        let mut p = own.get(&e.id).cloned().unwrap_or_default();
        if e.archive == "disc" {
            p = e.name.clone();
        } else if e.archive == ARCHIVE_NAME {
            if let Some(listed) = to_list.get(&p) {
                p = listed.clone();
            }
        }
        out.insert(e.id, p);
    }
    // the list's names are unique; an editor name can only clash by chance
    let mut order: Vec<&Entry> = entries.iter().collect();
    order.sort_by_key(|e| (out[&e.id] != own[&e.id], e.offset));
    let mut seen: HashMap<String, usize> = HashMap::new();
    for e in order {
        let p = out[&e.id].clone();
        let n = seen.entry(p.clone()).or_insert(0);
        *n += 1;
        if *n > 1 {
            out.insert(e.id, format!("{p}_{n}"));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chars;

    /// test_names.py's `mk`: an entry at offset 0x800 * i.
    fn mk(
        i: u64,
        refs: &[&str],
        kind: &str,
        label: &str,
        category: &str,
        twin: i64,
        tag: &str,
    ) -> Entry {
        let mut e = Entry::new(i, i * 0x800, 0x800, 0x800, 0, 0, 0);
        e.name = format!("{:08x}", i * 0x800);
        e.refs = refs.iter().map(|r| r.to_string()).collect();
        e.kind = kind.to_string();
        e.label = label.to_string();
        e.category = category.to_string();
        e.twin = twin;
        e.tag = tag.to_string();
        e
    }

    #[test]
    fn character_table_slots_name_their_files() {
        let _g = crate::layout::test_lock();
        let va = chars::subfiles_va() + (11 * chars::TRACKS) as u64 * 16;
        let model = mk(
            1,
            &[&format!("dol:.data:{va:#x}")],
            "container",
            "waluigi00.gpc",
            "",
            -1,
            "",
        );
        let batting = mk(
            2,
            &[&format!("dol:.data:{:#x}", va + 2 * 16)],
            "anim",
            "",
            "",
            -1,
            "",
        );
        let pose_va = chars::master_va() + (chars::ITEMS_BASE + 4) as u64 * 16;
        let pose = mk(
            3,
            &[&format!("dol:.data:{pose_va:#x}")],
            "unknown",
            "",
            "",
            -1,
            "",
        );
        let p = editor_paths(&[model, batting, pose]);
        assert_eq!(p[&1], "char/waluigi/model");
        assert_eq!(p[&2], "char/waluigi/anim_motb");
        assert_eq!(p[&3], "char/mario/handpose_batting");
    }

    #[test]
    fn copies_follow_their_twin_and_repeats_are_numbered() {
        let a = mk(
            1,
            &["menus:.data:0x10 SomeTable"],
            "container",
            "ball.gpc",
            "prop model",
            -1,
            "",
        );
        let b = mk(
            2,
            &["menus:.data:0x20 SomeTable+0x10"],
            "container",
            "ball.gpc",
            "prop model",
            -1,
            "",
        );
        let c = mk(3, &["scan:lzss-probe"], "container", "", "", 1, "mirror");
        let d = mk(4, &["scan:lzss-probe"], "unknown", "", "", -1, "leftover");
        let p = editor_paths(&[a, b, c, d]);
        assert_eq!(p[&1], "prop/ball");
        assert_eq!(p[&2], "prop/ball_2");
        assert_eq!(p[&3], "unreferenced/prop/ball");
        assert_eq!(p[&4], "unidentified/unknown_00002000");
    }

    #[test]
    fn mssb_dtk_names_win() {
        let _g = crate::layout::test_lock();
        // the same slots, named by mssb-dtk's asset list; the disc's own files keep their disc path
        let va = chars::subfiles_va() + (11 * chars::TRACKS) as u64 * 16;
        let model = mk(
            1,
            &[&format!("dol:.data:{va:#x}")],
            "container",
            "waluigi00.gpc",
            "",
            -1,
            "",
        );
        let batting = mk(
            2,
            &[&format!("dol:.data:{:#x}", va + 2 * 16)],
            "anim",
            "",
            "",
            -1,
            "",
        );
        let pose_va = chars::master_va() + (chars::ITEMS_BASE + 4) as u64 * 16;
        let pose = mk(
            3,
            &[&format!("dol:.data:{pose_va:#x}")],
            "unknown",
            "",
            "",
            -1,
            "",
        );
        let mut music = Entry::new(10000, 0, 0x100, 0x100, 0, 0, 0);
        music.name = "snd/my_snd_h/toy_h.adp".to_string();
        music.refs = vec!["disc:snd/my_snd_h/toy_h.adp".to_string()];
        music.archive = "disc".to_string();
        music.kind = "dtk-adpcm".to_string();
        let p = asset_paths(&[model, batting, pose, music]).unwrap();
        assert_eq!(p[&1], "char/waluigi/model.dat");
        assert_eq!(p[&2], "char/waluigi/anim_batting.dat");
        assert_eq!(p[&3], "aram/char/mario/handpose_batting.dat");
        assert_eq!(p[&10000], "snd/my_snd_h/toy_h.adp");
    }

    #[test]
    fn slug_collapses_runs_and_trims() {
        assert_eq!(slug("Peach's Garden"), "peach_s_garden");
        assert_eq!(slug("__A  b__"), "a_b");
        assert_eq!(slug("Dry Bones (gray)"), "dry_bones_gray");
    }

    #[test]
    fn unidentified_entries_name_themselves() {
        let mut e = Entry::new(3, 0x4000, 0x800, 0x800, 0, 0, 0);
        e.refs = vec!["dol:.data:12345678 x".to_string()];
        assert_eq!(editor_paths(&[e])[&3], "unidentified/_00004000");
    }
}
