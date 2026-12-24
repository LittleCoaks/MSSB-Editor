//! Port of zzzzdat/catalog.py.
//!
//! Group index entries into things a person recognises: characters, stadiums,
//! menus, movies, music, sounds. Built from the community names, the embedded
//! .gpc model names and the executable tables each entry is referenced from.
//! Anything that cannot be placed lands in "Everything else", grouped by table.
//!
//! Python returns dicts for the UI. Here [`build_catalog`] returns structs that
//! serialize to the same JSON (field names and order as the dict keys).
//!
//! Where Python would raise on a malformed reference (a hex field that does not
//! parse, a missing index), this returns a fallback so nothing panics. The
//! scanner writes every reference, so such input does not come from a disc.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::Serialize;

use crate::chars;
use crate::formats::FileInfo;
use crate::index::Entry;
use crate::layout::{self, Layout};
use crate::twins;

/// The table each DOL reference names: what `ref_runs` maps an address to.
pub type RefRuns = BTreeMap<String, String>;

/// .gpc model stem -> character
const CHARACTER_STEMS: &[(&str, &str)] = &[
    ("mario", "Mario"),
    ("luigi", "Luigi"),
    ("peach", "Peach"),
    ("daisy", "Daisy"),
    ("yoshi", "Yoshi"),
    ("donkey", "Donkey Kong"),
    ("diddy", "Diddy Kong"),
    ("dixie", "Dixie Kong"),
    ("wario", "Wario"),
    ("waluigi", "Waluigi"),
    ("koopa", "Bowser"),
    ("koopa_jr", "Bowser Jr."),
    ("koopa_t", "Koopa Troopa"),
    ("nokonoko", "Koopa Troopa"),
    ("patapata", "Paratroopa"),
    ("b_mario", "Baby Mario"),
    ("b_luigi", "Baby Luigi"),
    ("kinopio", "Toad"),
    ("kinopico", "Toadette"),
    ("kinoji", "Toadsworth"),
    ("teresa", "Boo"),
    ("king_teresa", "King Boo"),
    ("heiho", "Shy Guy"),
    ("kamekku", "Magikoopa"),
    ("karon", "Dry Bones"),
    ("bloodykaron", "Dry Bones"),
    ("monte_b", "Pianta"),
    ("monte", "Pianta"),
    ("mare", "Noki"),
    ("catherine", "Birdo"),
    ("choropu", "Monty Mole"),
    ("kuribo", "Goomba"),
    ("patakuri", "Paragoomba"),
    ("hb", "Hammer Bro"),
    ("boss_packun", "Petey Piranha"),
    ("jyugem", "Lakitu"),
    ("packun", "Piranha Plant"),
    ("wanwan", "Chain Chomp"),
];
const PART_STEMS: [&str; 4] = ["l_hand", "r_hand", "l_glove", "r_glove"];
const PART_NAMES: [(&str, &str); 4] = [
    ("l_hand", "Left hand"),
    ("r_hand", "Right hand"),
    ("l_glove", "Left glove"),
    ("r_glove", "Right glove"),
];

/// Community names use short / colour-variant forms; group them under one character.
const CANONICAL: [(&str, &str); 8] = [
    ("Diddy", "Diddy Kong"),
    ("DK", "Donkey Kong"),
    ("Dixie", "Dixie Kong"),
    ("Bowser Jr", "Bowser Jr."),
    ("Petey", "Petey Piranha"),
    ("Bro(H)", "Hammer Bro"),
    ("Bro(F)", "Fire Bro"),
    ("Bro(B)", "Boomerang Bro"),
];

/// The files the stadium props use, by their names (categorise's list).
const PROP_FILE_LABELS: [&str; 7] = [
    "sea00.gpc",
    "parts01.gpc",
    "wanwan_00.gpc",
    "packun.gpc",
    "parts00_00.gpc",
    "taru00.gpc",
    "parts0600_00.gpc",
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

/// kind -> the plain word for it; containers get something more specific in `categorise`.
const KIND_CATEGORY: [(&str, &str); 12] = [
    ("textures", "textures"),
    ("anim", "animation"),
    ("hvqm4", "movie"),
    ("adgc", "sound bank"),
    ("dsp-adpcm", "sound"),
    ("dtk-adpcm", "music"),
    ("musyx", "sound effects"),
    ("songs", "sequenced music"),
    ("text", "text"),
    ("roster", "game data"),
    ("rel", "code module"),
    ("error", "data"),
];

fn lookup(table: &[(&'static str, &'static str)], key: &str) -> Option<&'static str> {
    table.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
}

/// The value of a hex number as Python's `int(s, 16)` reads it (an optional
/// `0x` prefix). None where Python would raise.
pub fn parse_hex(s: &str) -> Option<u64> {
    let digits = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or(s);
    u64::from_str_radix(digits, 16).ok()
}

/// Python's `re.sub(r"\W+", "_", s.lower())`.
fn ident(s: &str) -> String {
    let mut out = String::new();
    let mut in_run = false;
    for c in s.to_lowercase().chars() {
        if c.is_alphanumeric() || c == '_' {
            out.push(c);
            in_run = false;
        } else if !in_run {
            out.push('_');
            in_run = true;
        }
    }
    out
}

/// The classification of an entry's references. Errors (a reference whose
/// address is not hex, which the scanner never writes) read as unclassified.
fn classify(refs: &[String]) -> Option<chars::Classification> {
    chars::classify_entry(refs).ok().flatten()
}

/// The first back-to-back value of a `dol:` reference's address.
fn dol_address(r: &str) -> Option<u64> {
    let head = r.split(' ').next()?;
    parse_hex(head.split(':').nth(2)?)
}

/// The `Musyx` group number of an entry, from its "group N" label.
pub fn musyx_group_id(e: &Entry) -> Option<u64> {
    let label = e.label.as_str();
    let digits = label.trim_end_matches(|c: char| c.is_ascii_digit());
    let num = &label[digits.len()..];
    if num.is_empty() || !digits.ends_with("group ") {
        return None;
    }
    num.parse().ok()
}

/// Python's `label.rsplit(".", 1)[0]`.
fn drop_extension(label: &str) -> &str {
    label.rsplit_once('.').map_or(label, |(a, _)| a)
}

/// The name a model stem is grouped under: lowercase, without its trailing
/// number (`mario00` -> `mario`, `parts0600_00` -> `parts0600`).
fn stem(label: &str) -> String {
    let s = drop_extension(label).to_lowercase();
    let t = s.trim_end_matches(|c: char| c.is_ascii_digit());
    if t.len() == s.len() {
        return s;
    }
    t.strip_suffix('_').unwrap_or(t).to_string()
}

/// A community name's canonical character name (Python's `canonical`).
pub fn canonical(name: &str) -> String {
    if let Some((_, v)) = CANONICAL.iter().find(|(k, _)| *k == name) {
        return v.to_string();
    }
    // Toad(B) -> Toad, Koopa(R) -> Koopa: drop a trailing "(...)" and the space before it
    let base = strip_trailing_parens(name);
    match base {
        "Koopa" => "Koopa Troopa".to_string(),
        "Paratroopa" => "Paratroopa".to_string(),
        _ => lookup(&CANONICAL, base).map_or_else(|| base.to_string(), str::to_string),
    }
}

/// Python's `re.sub(r"\s*\([^)]*\)$", "", name)`.
fn strip_trailing_parens(name: &str) -> &str {
    let Some(body) = name.strip_suffix(')') else {
        return name;
    };
    let Some(open) = body.rfind('(') else {
        return name;
    };
    if body[open + 1..].contains(')') {
        return name;
    }
    body[..open].trim_end()
}

/// The character a model stem belongs to.
fn character_stem(s: &str) -> Option<&'static str> {
    lookup(CHARACTER_STEMS, s)
}

/// A name a person would use: the character table's slot and role, else the
/// community name, else the character/part behind the embedded model name,
/// else what the unreferenced-file analysis (twins.py) made of it.
pub fn display_name(e: &Entry, by_id: &HashMap<u64, &Entry>) -> String {
    let c = classify(&e.refs);
    if let Some(c) = &c {
        if let Some(character) = c.character {
            return format!("{character} - {}", c.role);
        }
        return c.role.clone();
    }
    let tag: Vec<&str> = e.tag.split(':').collect();
    if tag[0] == "animsrc" {
        let cat = tag
            .get(2)
            .and_then(|k| lookup(&SOURCE_CATEGORIES, k))
            .unwrap_or("misc");
        let who = match tag.get(1) {
            Some(&"-") | None => String::new(),
            Some(slot) => {
                let name = slot
                    .parse::<usize>()
                    .ok()
                    .and_then(|s| chars::SLOT_NAMES.get(s))
                    .copied()
                    .unwrap_or("");
                format!("{name} - ")
            }
        };
        let twin = if e.twin >= 0 {
            by_id.get(&(e.twin as u64)).copied()
        } else {
            None
        };
        let same = match twin.and_then(|t| classify(&t.refs)) {
            Some(ct) if ct.role.starts_with("animations") => format!(" (names {})", ct.role),
            _ => String::new(),
        };
        return format!("{who}{cat} animation source{same}");
    }
    if tag[0] == "proto" {
        return match tag.get(1) {
            Some(k) => format!(
                "prototype {} animations",
                lookup(&SOURCE_CATEGORIES, k).unwrap_or("misc")
            ),
            None if !e.label.is_empty() => {
                format!("prototype {}", drop_extension(&e.label))
            }
            None => format!("prototype {}", e.kind),
        };
    }
    if let Some(t) = by_id
        .get(&(e.twin as u64))
        .filter(|_| tag[0] == twins::TAG_50HZ)
    {
        return format!("{} (50 Hz)", display_name(t, by_id));
    }
    if e.twin >= 0 {
        if let Some(t) = by_id.get(&(e.twin as u64)) {
            let name = display_name(t, by_id);
            return format!(
                "copy of {}",
                if name.is_empty() {
                    format!("file {}", e.twin)
                } else {
                    name
                }
            );
        }
    }
    let tbl = table_of(e, None);
    if tbl == "event-sets" {
        if let Some(va) = e.refs.first().and_then(|r| dol_address(r)) {
            let n = (va as i64 - layout::current().event_copy_va as i64).div_euclid(16);
            return format!("hand-pose event set {n} (copy outside ARAM)");
        }
    }
    if !e.known.is_empty() {
        return e.known.replace("First Found ", "");
    }
    if e.kind == "musyx" {
        let gid = musyx_group_id(e);
        let slots: Vec<usize> = gid
            .and_then(|g| u8::try_from(g).ok())
            .and_then(|g| chars::VOICE_SLOTS.get(&g).cloned())
            .unwrap_or_default();
        let names: Vec<&str> = slots.iter().map(|&s| chars::SLOT_NAMES[s]).collect();
        if !names.is_empty() && e.naud <= 40 {
            let also = if names.len() > 1 {
                format!(" (also {})", names[1..].join(", "))
            } else {
                String::new()
            };
            return format!("{} - sounds{also}", names[0]);
        }
        if !names.is_empty() {
            return format!(
                "Sound effects group {} (shared: {})",
                gid.unwrap_or(0),
                names.join(", ")
            );
        }
    }
    let lab = if !e.label.is_empty() {
        e.label.clone()
    } else {
        e.names
            .iter()
            .find(|n| n.ends_with(".gpc"))
            .cloned()
            .unwrap_or_default()
    };
    if !lab.is_empty() {
        let s = stem(&lab);
        if let Some(name) = lookup(&PART_NAMES, &s) {
            return name.to_string();
        }
        if let Some(name) = character_stem(&s) {
            return name.to_string();
        }
        return drop_extension(&lab).to_string();
    }
    String::new()
}

/// The character an entry belongs to, if its name or model says so.
pub fn character_of(e: &Entry) -> Option<String> {
    if let Some(slot) = chars::slot_from_community(&e.known) {
        return Some(chars::SLOT_NAMES[slot].to_string());
    }
    if let Some(rest) = e.known.strip_prefix("First Found ") {
        if !rest.is_empty() && !rest.contains('\n') {
            return Some(canonical(rest));
        }
    }
    let names = std::iter::once(&e.label).chain(e.names.iter());
    for n in names {
        if n.is_empty() || !n.ends_with(".gpc") {
            continue;
        }
        let s = stem(n);
        if PART_STEMS.contains(&s.as_str()) {
            continue;
        }
        if let Some(c) = character_stem(&s) {
            return Some(c.to_string());
        }
    }
    None
}

/// Whether `va` falls in a table of `count` 16-byte records at `base`.
fn in_table(va: u64, base: u64, count: i64) -> bool {
    count > 0 && va >= base && va - base < count as u64 * 16
}

/// The DOL tables this program knows by sight, named after what they hold
/// instead of after a symbol: the decomp's symbol names only exist for the US
/// build, and every build puts these tables somewhere else.
fn dol_table(va: u64) -> Option<&'static str> {
    let l: Layout = layout::current();
    let tables: [(&str, u64, i64); 7] = [
        (
            "subfiles",
            l.subfiles_va,
            (chars::SLOTS * chars::TRACKS) as i64,
        ),
        ("hands", l.hand_table_va, (chars::SLOTS * 6) as i64),
        (
            "event-sets",
            l.event_copy_va,
            l.master_entries as i64 - layout::MASTER_SHARED_BASE as i64,
        ),
        ("master", l.master_va, l.master_entries as i64),
        ("stadiums", l.stadium_va, (l.stadiums * 3) as i64),
        ("musyx", l.musyx_va, l.musyx_count as i64),
        ("screens", l.rel_table_va, l.rel_table_count as i64),
    ];
    tables
        .iter()
        .find(|(_, base, count)| in_table(va, *base, *count))
        .map(|(name, _, _)| *name)
}

/// `module:section:address` -> the address its run of descriptors starts at.
///
/// Without the decomp's symbols -- which only exist for the US build -- every
/// descriptor would be its own table and the catalog would fill with one-item
/// groups. Descriptors sit in tables of back-to-back 16-byte records, so the
/// run an address belongs to stands in for the symbol's name.
pub fn ref_runs(entries: &[Entry]) -> RefRuns {
    let mut seen: BTreeMap<(String, String), BTreeSet<u64>> = BTreeMap::new();
    for e in entries {
        for r in &e.refs {
            let head = r.split(' ').next().unwrap_or("");
            let parts: Vec<&str> = head.split(':').collect();
            if parts.len() == 3 && parts[0] != "scan" && parts[0] != "disc" {
                if let Some(a) = parse_hex(parts[2]) {
                    seen.entry((parts[0].to_string(), parts[1].to_string()))
                        .or_default()
                        .insert(a);
                }
            }
        }
    }
    let mut out = RefRuns::new();
    for ((mod_, sec), addrs) in &seen {
        for &a in addrs {
            let key = format!("{mod_}:{sec}:{a:#x}");
            let start = a
                .checked_sub(16)
                .filter(|p| addrs.contains(p))
                .and_then(|p| out.get(&format!("{mod_}:{sec}:{p:#x}")).cloned());
            out.insert(key.clone(), start.unwrap_or(key));
        }
    }
    out
}

/// The table an entry's first reference is in.
pub fn table_of(e: &Entry, runs: Option<&RefRuns>) -> String {
    let Some(r) = e.refs.first() else {
        return "unreferenced".to_string();
    };
    if r.starts_with("scan:") {
        return r.clone();
    }
    let head = r.split(' ').next().unwrap_or("");
    if head.starts_with("dol:") {
        if let Some(known) = dol_address(r).and_then(dol_table) {
            return known.to_string();
        }
    }
    if let Some((_, rest)) = r.split_once(' ') {
        return rest.split('+').next().unwrap_or("").to_string();
    }
    runs.and_then(|m| m.get(head))
        .cloned()
        .unwrap_or_else(|| head.to_string())
}

/// The thumbnail URL the asset browser shows for an entry with textures.
pub fn thumb_for(e: &Entry) -> Option<String> {
    (e.ntex != 0).then(|| format!("/api/entry/{}/tex/{}.png", e.id, e.thumb))
}

/// What an entry is, in the words the asset browser filters by: a container
/// is a "character model", "hand model", "glove model", "texture set",
/// "stadium", "prop model", plain "textures" (a pack of images) or "model";
/// other kinds map straight from KIND_CATEGORY. `fi` (the parsed file) tells
/// an image pack from a model pack; without it the section counts decide.
///
/// `runs` is None where Python had no runs (the table name is then not used).
pub fn categorise(e: &Entry, fi: Option<&FileInfo>, runs: Option<&RefRuns>) -> String {
    if e.archive == "disc" {
        return "music".to_string();
    }
    if e.kind != "container" {
        if e.kind == "unknown" {
            let cc = classify(&e.refs);
            let role = cc.as_ref().map_or("", |c| c.role.as_str());
            if role.contains("hand-pose") || role.contains("event set") {
                return "hand-pose track".to_string();
            }
            if e.known.contains("Camera") {
                return "camera data".to_string();
            }
            return "data".to_string();
        }
        if e.kind == "musyx" && !e.label.contains("effects") {
            return "instrument bank".to_string();
        }
        let cc = classify(&e.refs);
        let role = cc.as_ref().map_or("", |c| c.role.as_str());
        if e.kind == "textures" && role.starts_with("textures") {
            // a colour variant's textures for a character's body model
            return "texture set".to_string();
        }
        return lookup(&KIND_CATEGORY, &e.kind).map_or_else(|| e.kind.clone(), str::to_string);
    }
    let cc = classify(&e.refs);
    let role = cc.as_ref().map_or("", |c| c.role.as_str());
    let label = e.label.to_lowercase();
    if role.ends_with("hand") || label.starts_with("l_hand") || label.starts_with("r_hand") {
        return "hand model".to_string();
    }
    if role.ends_with("glove") || label.starts_with("l_glove") || label.starts_with("r_glove") {
        return "glove model".to_string();
    }
    if role.starts_with("textures") {
        return "texture set".to_string();
    }
    if role == "model" || role == "low-detail model" || role.starts_with("body model") {
        return "character model".to_string();
    }
    if cc.as_ref().is_some_and(|c| c.table == "subfiles") {
        return "character model".to_string();
    }
    let tbl = match runs {
        Some(r) => table_of(e, Some(r)),
        None => String::new(),
    };
    if tbl == "StadiumPropFiles" || PROP_FILE_LABELS.contains(&label.as_str()) {
        return "stadium props".to_string();
    }
    if tbl == "stadiums"
        || (!e.known.is_empty() && (e.known.contains("Stadium") || e.known.contains("Park")))
        || label.starts_with("stadium")
    {
        return "stadium".to_string();
    }
    let has_model = match fi {
        Some(f) => f.sections.iter().any(|s| s.kind == "geopalette"),
        // sections that are not texture tables
        None => e.nsec > 0 && e.ntex < e.nsec,
    };
    if !has_model {
        return "textures".to_string();
    }
    if label.ends_with(".gpc") {
        return "prop model".to_string();
    }
    "model".to_string()
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Group {
    pub id: String,
    pub name: String,
    pub items: Vec<u64>,
    pub thumb: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Category {
    pub id: String,
    pub name: String,
    pub count: usize,
    pub groups: Vec<Group>,
}

/// `build_catalog`'s result: the categories the UI shows and each entry's name.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Catalog {
    pub categories: Vec<Category>,
    pub names: BTreeMap<u64, String>,
}

/// Where an entry goes: (category id, category name, group id, group name).
struct Place {
    cat: &'static str,
    cat_name: &'static str,
    grp: String,
    grp_name: String,
}

fn place(cat: &'static str, cat_name: &'static str, grp: &str, grp_name: &str) -> Place {
    Place {
        cat,
        cat_name,
        grp: grp.to_string(),
        grp_name: grp_name.to_string(),
    }
}

fn character_place(ch: &str) -> Place {
    place("characters", "Characters", &ident(ch), ch)
}

fn where_is(e: &Entry, runs: &RefRuns) -> Place {
    if e.archive == "disc" {
        return place("music", "Music", "streams", "Streamed music");
    }
    match e.kind.as_str() {
        "hvqm4" => return place("movies", "Movies", "movies", "Movies"),
        "songs" => return place("music", "Music", "songs", "Sequenced songs"),
        "text" => return place("other", "Everything else", "text", "Text strings"),
        "roster" => return place("other", "Everything else", "roster", "Preset team rosters"),
        "musyx" => {
            let gid = musyx_group_id(e);
            let slots: Vec<usize> = gid
                .and_then(|g| u8::try_from(g).ok())
                .and_then(|g| chars::VOICE_SLOTS.get(&g).cloned())
                .unwrap_or_default();
            if !slots.is_empty() && e.naud <= 40 {
                // a character's own sound group (big shared groups excluded)
                return character_place(chars::SLOT_NAMES[slots[0]]);
            }
            return if e.label.contains("effects") {
                place("sounds", "Sounds", "sfx", "Sound effects")
            } else {
                place("sounds", "Sounds", "instruments", "Instrument banks")
            };
        }
        "adgc" | "dsp-adpcm" => return place("sounds", "Sounds", "banks", "Sound banks"),
        _ => {}
    }
    if e.naud != 0 {
        return place("sounds", "Sounds", "banks", "Sound banks");
    }
    if let Some(rest) = e.tag.strip_prefix("animsrc:") {
        let slot = rest.split(':').next().unwrap_or("");
        if slot != "-" {
            return match slot
                .parse::<usize>()
                .ok()
                .and_then(|s| chars::SLOT_NAMES.get(s))
            {
                Some(ch) => character_place(ch),
                None => place("other", "Everything else", "other", "Everything else"),
            };
        }
        return place(
            "unused",
            "Unused data",
            "animsrc",
            "Animation sources (no character)",
        );
    }
    if e.tag == "mirror" || e.tag.starts_with("proto") || e.tag == "leftover" {
        let key = e.tag.split(':').next().unwrap_or("");
        return match key {
            "mirror" => place(
                "unused",
                "Unused data",
                "mirror",
                "Earlier copy of the character data",
            ),
            "proto" => place(
                "unused",
                "Unused data",
                "proto",
                "Prototype animation library",
            ),
            _ => place("unused", "Unused data", "leftover", "Leftovers"),
        };
    }
    let mut ch = character_of(e);
    let tbl = table_of(e, Some(runs));
    let cc = classify(&e.refs);
    if let Some(c) = cc.as_ref().and_then(|c| c.character) {
        ch = Some(c.to_string());
    }
    if let Some(ch) = ch {
        return character_place(&ch);
    }
    if cc.is_some() || tbl == "event-sets" {
        return place(
            "characters",
            "Characters",
            "_shared",
            "Hand-pose event sets",
        );
    }
    let stadium_known =
        !e.known.is_empty() && (e.known.contains("Stadium") || e.known.contains("Park"));
    if stadium_known || tbl == "stadiums" || tbl == "StadiumPropFiles" {
        let name = if !e.known.is_empty() {
            e.known.clone()
        } else {
            match tbl.as_str() {
                "stadiums" => "Stadium files".to_string(),
                "StadiumPropFiles" => "Mario Stadium props".to_string(),
                _ => tbl.clone(),
            }
        };
        return place("stadiums", "Stadiums", &ident(&name), &name);
    }
    if e.kind == "anim" && tbl == "subfiles" {
        return place(
            "characters",
            "Characters",
            "_animations",
            "Animations (unsorted)",
        );
    }
    if e.module() == "menus" && e.ntex != 0 {
        return place(
            "menus",
            "Menus & UI",
            &format!("menus_{tbl}"),
            &format!("Menu textures ({tbl})"),
        );
    }
    if tbl == "screens" && e.ntex != 0 {
        return place("menus", "Menus & UI", "screens", "Screens & UI (main.dol)");
    }
    if tbl == "DebugTexFiles" {
        return place("menus", "Menus & UI", "debug", "Debug menu");
    }
    if !e.label.is_empty() && e.label.ends_with(".gpc") {
        return Place {
            cat: "props",
            cat_name: "Props & objects",
            grp: stem(&e.label),
            grp_name: drop_extension(&e.label).to_string(),
        };
    }
    place("other", "Everything else", &tbl, &tbl)
}

/// Group the entries into the catalog the UI shows.
pub fn build_catalog(entries: &[Entry]) -> Catalog {
    let by_id: HashMap<u64, &Entry> = entries.iter().map(|e| (e.id, e)).collect();
    let runs = ref_runs(entries);
    // category id -> (name, group id -> group)
    let mut cats: BTreeMap<&'static str, (&'static str, BTreeMap<String, Group>)> = BTreeMap::new();
    let mut names: BTreeMap<u64, String> = BTreeMap::new();
    for e in entries {
        if e.archive == "aaaa.dat" {
            continue;
        }
        let p = where_is(e, &runs);
        let (_, groups) = cats
            .entry(p.cat)
            .or_insert_with(|| (p.cat_name, BTreeMap::new()));
        let g = groups.entry(p.grp.clone()).or_insert_with(|| Group {
            id: p.grp.clone(),
            name: p.grp_name.clone(),
            items: Vec::new(),
            thumb: None,
        });
        g.items.push(e.id);
        let dn = display_name(e, &by_id);
        if !dn.is_empty() {
            names.insert(e.id, dn);
        }
        if g.thumb.is_none() && e.ntex != 0 {
            g.thumb = thumb_for(e);
        }
    }

    let order = [
        "characters",
        "stadiums",
        "menus",
        "props",
        "movies",
        "music",
        "sounds",
        "other",
        "unused",
    ];
    let mut out = Vec::new();
    for cid in order {
        let Some((name, groups)) = cats.get(cid) else {
            continue;
        };
        let mut groups: Vec<Group> = groups.values().cloned().collect();
        groups.sort_by(|a, b| {
            a.id.starts_with('_')
                .cmp(&b.id.starts_with('_'))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        out.push(Category {
            id: cid.to_string(),
            name: name.to_string(),
            count: groups.iter().map(|g| g.items.len()).sum(),
            groups,
        });
    }
    Catalog {
        categories: out,
        names,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chars;

    /// test_catalog.py's `mk`: an entry at offset 0x1000 * id.
    fn mk(id: u64, refs: &[&str], label: &str, known: &str, kind: &str, ntex: u64) -> Entry {
        let mut e = Entry::new(id, 0x1000 * id, 0x800, 0x800, 4, 11, 4);
        e.name = format!("{id:08x}");
        e.refs = refs.iter().map(|r| r.to_string()).collect();
        e.kind = kind.to_string();
        e.ntex = ntex;
        e.label = label.to_string();
        e.known = known.to_string();
        e
    }

    fn group<'a>(cat: &'a Catalog, cat_id: &str, name: &str) -> &'a Group {
        cat.categories
            .iter()
            .find(|c| c.id == cat_id)
            .and_then(|c| c.groups.iter().find(|g| g.name == name))
            .unwrap_or_else(|| panic!("no group {name} in {cat_id}"))
    }

    #[test]
    fn canonical_names() {
        assert_eq!(canonical("Toad(B)"), "Toad");
        assert_eq!(canonical("Koopa(R)"), "Koopa Troopa");
        assert_eq!(canonical("Bro(H)"), "Hammer Bro");
        assert_eq!(canonical("DK"), "Donkey Kong");
    }

    #[test]
    fn display_name_and_grouping() {
        let _g = crate::layout::test_lock();
        let slot_ref = format!(
            "dol:.data:{:#x} CharacterFiles+0x10",
            chars::subfiles_va() + 16
        );
        let e_slot = mk(1, &[&slot_ref], "mario00.gpc", "", "container", 0);
        let e_known = mk(
            2,
            &["menus:.data:0x241c lbl_2_data_241C"],
            "b_luigi00.gpc",
            "First Found Baby Luigi",
            "container",
            0,
        );
        let e_gpc = mk(3, &["scan:lzss-probe"], "kinopio00.gpc", "", "container", 0);
        let e_var = mk(
            6,
            &["scan:lzss-probe"],
            "kinopio00.gpc",
            "First Found Toad(G)",
            "container",
            0,
        );
        let mut e_hand = mk(4, &["scan:lzss-probe"], "L_hand07.gpc", "", "container", 0);
        e_hand.names = vec!["L_hand07.gpc".to_string(), "mario00.gpc".to_string()];
        let e_movie = mk(
            5,
            &["dol:.data:0x801092c8 BootSequenceFiles"],
            "",
            "movie1.HVQM4",
            "hvqm4",
            0,
        );
        let cat = build_catalog(&[e_slot, e_known, e_gpc, e_hand, e_movie, e_var]);
        assert_eq!(cat.names[&1], "Mario - low-detail model");
        assert_eq!(cat.names[&2], "Baby Luigi");
        assert_eq!(cat.names[&3], "Toad");
        assert_eq!(cat.names[&4], "Left hand");
        assert!(group(&cat, "characters", "Mario").items.contains(&1));
        assert!(group(&cat, "characters", "Mario").items.contains(&4)); // the hand is filed by its owner's model name
        assert!(group(&cat, "characters", "Baby Luigi").items.contains(&2));
        assert!(group(&cat, "characters", "Toad").items.contains(&3));
        assert!(group(&cat, "characters", "Toad (green)").items.contains(&6));
        let movies = cat.categories.iter().find(|c| c.id == "movies").unwrap();
        assert!(movies.groups[0].items.contains(&5));
    }

    #[test]
    fn analysis_tags_name_and_group() {
        let _g = crate::layout::test_lock();
        let mut src = mk(1, &["scan:lzss-probe"], "", "", "anim", 0);
        src.offset = 0x0F12_C800;
        src.tag = "animsrc:0:b".to_string();
        src.twin = 2;
        let mut shipped = mk(
            2,
            &["dol:.data:0x800f1d98 CharacterFiles+0x20"],
            "",
            "",
            "anim",
            0,
        );
        shipped.offset = 0x1000;
        shipped.tag = "names:1".to_string();
        let mut copy = mk(3, &["scan:AdGCForm"], "", "", "container", 0);
        copy.offset = 0x19A6_F800;
        copy.tag = "mirror".to_string();
        copy.twin = 2;
        let by_id: HashMap<u64, &Entry> =
            [&src, &shipped, &copy].iter().map(|e| (e.id, *e)).collect();
        assert_eq!(
            display_name(&src, &by_id),
            "Mario - batting animation source (names animations 1)"
        );
        assert!(display_name(&copy, &by_id).starts_with("copy of Mario - animations 1"));
        let cat = build_catalog(&[src.clone(), shipped.clone(), copy.clone()]);
        assert!(group(&cat, "characters", "Mario").items.contains(&1));
        let mirror = cat.categories.iter().find(|c| c.id == "unused").unwrap();
        assert!(mirror
            .groups
            .iter()
            .any(|g| g.id == "mirror" && g.items.contains(&3)));
    }
}
