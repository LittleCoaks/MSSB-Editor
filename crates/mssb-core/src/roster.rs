//! Port of zzzzdat/roster.py.
//!
//! The DOL tables in `chars` describe 54 slots; colour variants (the five
//! Toads, four Shy Guys, ...) are separate slots that share one body model and
//! one set of animations and sounds. The game itself numbers 32 characters
//! (`chars::ID_BASE_SLOT`), and that is the list a person expects to see. This
//! module folds the slots onto those 32 and gathers, per character:
//!
//! * the models: the slot's model pack, its low-detail copy (the second
//!   sub-file, used at a distance) and the body model in the ARAM chunk;
//! * the colour variants: every slot sharing the model, with the texture set
//!   that recolours it (red Dry Bones instead has a body model of its own);
//! * the equipment: hands and gloves from the master table's sub-items;
//! * the 17 animation banks, labelled by what they animate (batting, running,
//!   ...) from the sequence names the source banks kept;
//! * the voice group: the MusyX sound-effect group game.rel loads for the
//!   character, with its samples;
//! * every file the slot owns, for downloading.
//!
//! Python caches `detail` on the store. This port does not cache: every call
//! reads the store again.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Result};
use serde::Serialize;
use serde_json::{Map, Value};

use crate::anim;
use crate::chars;
use crate::formats::SfxInfo;
use crate::index::Entry;
use crate::store::models::{ModelOpts, ModelSummary};
use crate::store::Store;
use crate::twins;

/// (track, role) for the two model packs of a slot's sub-file table.
const MODEL_ROLES: [(usize, &str); 2] = [(0, "model"), (1, "low-detail model")];
/// (master sub-item, role) for the hands and gloves.
const PART_ROLES: [(usize, &str); 4] = [
    (0, "left hand"),
    (1, "right hand"),
    (2, "left glove"),
    (3, "right glove"),
];
/// (master sub-item, role) for the grips.
const ITEM_ROLES: [(usize, &str); 3] = [
    (4, "batting grip"),
    (5, "pitching grip"),
    (6, "catching grip"),
];

/// Python's KeyError for a character id that is not one of the 32.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoCharacter(pub usize);

impl fmt::Display for NoCharacter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "no character {}", self.0)
    }
}

impl std::error::Error for NoCharacter {}

/// `re.sub(r"[^A-Za-z0-9_.-]+", "_", s)`: each run of other characters becomes one underscore.
fn file_safe(s: &str) -> String {
    let mut out = String::new();
    let mut in_run = false;
    for c in s.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-') {
            out.push(c);
            in_run = false;
        } else if !in_run {
            out.push('_');
            in_run = true;
        }
    }
    out
}

/// Every descriptor VA in the DOL to the first entry that names it. Python
/// `int(..., 16)` raises on a bad address, so this does too.
fn by_va(store: &Store) -> Result<HashMap<u64, &Entry>> {
    let mut out: HashMap<u64, &Entry> = HashMap::new();
    for e in store.zzzz_entries() {
        for r in &e.refs {
            let Some(rest) = r.strip_prefix("dol:.data:") else {
                continue;
            };
            let addr = rest.split(':').next().unwrap_or("");
            let addr = addr.split(' ').next().unwrap_or("").trim();
            let hex = addr
                .strip_prefix("0x")
                .or_else(|| addr.strip_prefix("0X"))
                .unwrap_or(addr);
            let va = u64::from_str_radix(hex, 16)
                .map_err(|_| anyhow!("invalid literal for int() with base 16: {addr:?}"))?;
            out.entry(va).or_insert(e);
        }
    }
    Ok(out)
}

/// The sub-file descriptor of `slot`'s `track`.
fn sub<'a>(by: &HashMap<u64, &'a Entry>, slot: usize, track: usize) -> Option<&'a Entry> {
    let va = chars::subfiles_va() + ((slot * chars::TRACKS + track) * 16) as u64;
    by.get(&va).copied()
}

/// The master table's descriptor `i`.
fn master<'a>(by: &HashMap<u64, &'a Entry>, i: usize) -> Option<&'a Entry> {
    by.get(&(chars::master_va() + (i as u64) * 16)).copied()
}

/// The MusyX group game.rel loads for character `cid`, if the disc has it.
fn voice_entry(store: &Store, cid: usize) -> Option<&Entry> {
    let gid = chars::ID_VOICE_GROUP.get(cid)?;
    let want = format!("group {gid}");
    store
        .zzzz_entries()
        .into_iter()
        .find(|e| e.kind == "musyx" && e.label.ends_with(&want))
}

/// The letter of a sequence name matching `^([a-z])(\d\d)_` (`b00_wa_000`).
fn seq_letter(name: &str) -> Option<&str> {
    let b = name.as_bytes();
    let ok = b.len() >= 4
        && b[0].is_ascii_lowercase()
        && b[1].is_ascii_digit()
        && b[2].is_ascii_digit()
        && b[3] == b'_';
    ok.then(|| &name[..1])
}

/// 'batting', 'running', ... from the sequence names, else ''. The most common
/// letter wins; a tie goes to the letter seen first (Python `Counter.most_common`).
fn bank_category(names: &[String]) -> String {
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for n in names {
        let Some(letter) = seq_letter(n) else {
            continue;
        };
        if twins::category_name(letter).is_none() {
            continue;
        }
        match counts.iter_mut().find(|(l, _)| *l == letter) {
            Some(c) => c.1 += 1,
            None => counts.push((letter, 1)),
        }
    }
    let mut best: Option<(&str, usize)> = None;
    for &(letter, n) in &counts {
        if best.is_none_or(|b| n > b.1) {
            best = Some((letter, n));
        }
    }
    best.and_then(|(letter, _)| twins::category_name(letter))
        .unwrap_or("")
        .to_string()
}

/// One of a character's slots: the slot number and its name.
#[derive(Debug, Clone, Serialize)]
pub struct CharacterSlot {
    pub slot: usize,
    pub name: &'static str,
}

/// One of the game's 32 characters.
#[derive(Debug, Clone, Serialize)]
pub struct Character {
    pub id: usize,
    pub name: &'static str,
    /// the slot the character is named by
    pub slot: usize,
    pub slots: Vec<CharacterSlot>,
}

/// The 32 characters in the game's own order (Python `character_ids`).
pub fn character_ids() -> Vec<Character> {
    chars::ID_BASE_SLOT
        .iter()
        .enumerate()
        .map(|(cid, &base)| {
            let base = base as usize;
            let slots = (0..chars::SLOTS)
                .filter(|&s| chars::CHARACTER_ID[s] == cid)
                .map(|s| CharacterSlot {
                    slot: s,
                    name: chars::SLOT_NAMES[s],
                })
                .collect();
            Character {
                id: cid,
                name: chars::base_name(chars::SLOT_NAMES[base]),
                slot: base,
                slots,
            }
        })
        .collect()
}

/// One row of the roster list.
#[derive(Debug, Clone, Serialize)]
pub struct Summary {
    #[serde(flatten)]
    pub character: Character,
    pub thumb: Option<u64>,
    pub model_entry: Option<u64>,
    pub sound_entry: Option<u64>,
    /// the number of slots (not the variant list `detail` gives)
    pub variants: usize,
}

/// The 32 characters with the entries that show each one.
pub fn summary(store: &Store) -> Result<Vec<Summary>> {
    let by = by_va(store)?;
    Ok(character_ids()
        .into_iter()
        .map(|c| {
            let e = sub(&by, c.slot, 0);
            let voice = voice_entry(store, c.id);
            let variants = c.slots.len();
            Summary {
                thumb: e.filter(|e| e.ntex > 0).map(|e| e.id),
                model_entry: e.map(|e| e.id),
                sound_entry: voice.map(|v| v.id),
                variants,
                character: c,
            }
        })
        .collect())
}

/// A model pack (Python `_model_summary`): the first GeoPalette's numbers, and
/// every GeoPalette in the file under `models`.
#[derive(Debug, Clone, Serialize)]
pub struct ModelRecord {
    pub role: String,
    pub entry: u64,
    pub section: usize,
    pub meshes: Vec<String>,
    pub triangles: usize,
    /// the entry's texture count
    pub textures: u64,
    pub size: u64,
    pub models: Vec<ModelSummary>,
}

/// An attached hand or glove: a model record with its hand-pose data.
#[derive(Debug, Clone, Serialize)]
pub struct PartRecord {
    #[serde(flatten)]
    pub model: ModelRecord,
    pub poses: usize,
    pub bat_pose: Option<usize>,
}

/// A colour variant (Python `variants` items in `detail`).
#[derive(Debug, Clone, Serialize)]
pub struct VariantRecord {
    pub slot: usize,
    pub name: &'static str,
    pub texture_entry: Option<u64>,
    pub own: bool,
    /// set when the slot has a body model of its own: role -> entry
    pub models: Option<Map<String, Value>>,
}

/// An animation bank (Python `banks` items in `detail`).
#[derive(Debug, Clone, Serialize)]
pub struct BankRecord {
    pub key: String,
    pub entry: u64,
    pub track: usize,
    pub category: String,
    pub file: &'static str,
    pub label: String,
    pub sequences: Vec<String>,
    pub playable: usize,
    pub named: bool,
}

/// One sample of the voice group.
#[derive(Debug, Clone, Serialize)]
pub struct SampleRecord {
    pub n: usize,
    pub seconds: f64,
    pub rate: u32,
    pub label: String,
}

/// The voice group (Python `sounds` in `detail`).
#[derive(Debug, Clone, Serialize)]
pub struct SoundsRecord {
    pub entry: u64,
    pub group: Option<u16>,
    pub samples: Vec<SampleRecord>,
    pub sfx: Vec<SfxInfo>,
}

/// A file the character owns, for downloading.
#[derive(Debug, Clone, Serialize)]
pub struct FileRecord {
    pub entry: u64,
    pub role: String,
    pub kind: String,
    pub size: u64,
    pub slot: Option<usize>,
    /// the entry's texture count
    pub textures: u64,
    /// the entry's audio stream count
    pub audio: u64,
}

/// Everything about one character.
#[derive(Debug, Clone, Serialize)]
pub struct Detail {
    #[serde(flatten)]
    pub character: Character,
    pub thumb: Option<u64>,
    pub models: Vec<ModelRecord>,
    pub variants: Vec<VariantRecord>,
    pub parts: Vec<PartRecord>,
    pub banks: Vec<BankRecord>,
    pub sounds: Option<SoundsRecord>,
    pub files: Vec<FileRecord>,
    /// the attachments the viewer can hang on the wrists: "bat", "glove", "hand"
    pub viewer_parts: Vec<&'static str>,
}

/// The files a character owns, each listed once per (entry, role).
#[derive(Default)]
struct Files(Vec<FileRecord>);

impl Files {
    fn add(&mut self, e: Option<&Entry>, role: &str, slot: Option<usize>) {
        let Some(e) = e else {
            return;
        };
        if self.0.iter().any(|f| f.entry == e.id && f.role == role) {
            return;
        }
        self.0.push(FileRecord {
            entry: e.id,
            role: role.to_string(),
            kind: e.kind.clone(),
            size: e.size,
            slot,
            textures: e.ntex,
            audio: e.naud,
        });
    }
}

/// A model record for `e`, or None when it is missing, not a container, or has no model.
fn model_record(store: &Store, e: Option<&Entry>, role: &str) -> Result<Option<ModelRecord>> {
    let Some(e) = e else {
        return Ok(None);
    };
    if store.info(e)?.kind != "container" {
        return Ok(None);
    }
    let models = store.models(e)?;
    let Some(first) = models.first() else {
        return Ok(None);
    };
    let (section, meshes, triangles) = (first.section, first.meshes.clone(), first.triangles);
    Ok(Some(ModelRecord {
        role: role.to_string(),
        entry: e.id,
        section,
        meshes,
        triangles,
        textures: e.ntex,
        size: e.size,
        models,
    }))
}

/// Everything about character `cid`. Errors with [`NoCharacter`] when `cid`
/// is not one of the 32.
pub fn detail(store: &Store, cid: usize) -> Result<Detail> {
    if cid >= chars::ID_BASE_SLOT.len() {
        return Err(NoCharacter(cid).into());
    }
    let by = by_va(store)?;
    let c = character_ids()
        .into_iter()
        .nth(cid)
        .ok_or(NoCharacter(cid))?;
    let base = c.slot;
    let mut files = Files::default();

    // models: the base slot's packs and the ARAM body
    let mut models = Vec::new();
    for (t, role) in MODEL_ROLES {
        let e = sub(&by, base, t);
        if let Some(m) = model_record(store, e, role)? {
            models.push(m);
        }
        files.add(e, role, Some(base));
    }
    let body = master(&by, chars::SLOT_MODEL[base] as usize);
    if let Some(m) = model_record(store, body, "body model (ARAM copy)")? {
        models.push(m);
    }
    files.add(body, "body model (ARAM copy)", Some(base));

    // colour variants: every slot on this model, with its texture set
    let mut sets: HashMap<usize, &Entry> = HashMap::new();
    for e in store.zzzz_entries() {
        if let Some(cx) = chars::classify_entry(&e.refs)? {
            if cx.role == "textures (ARAM)" {
                if let Some(s) = cx.slot {
                    sets.insert(s, e);
                }
            }
        }
    }
    let slot_list: Vec<usize> = std::iter::once(base)
        .chain(c.slots.iter().map(|x| x.slot).filter(|&s| s != base))
        .collect();
    let mut variants = Vec::new();
    for s in slot_list {
        let t = sets.get(&s).copied();
        let mut v = VariantRecord {
            slot: s,
            name: chars::SLOT_NAMES[s],
            texture_entry: t.map(|e| e.id),
            own: s == base || t.is_none(),
            models: None,
        };
        if chars::SLOT_MODEL[s] != chars::SLOT_MODEL[base] {
            // a variant with a body model of its own (red Dry Bones is
            // bloodyKaron, not Karon retextured): its entry for each model role
            let mut own: Vec<(&str, Option<&Entry>)> = MODEL_ROLES
                .iter()
                .map(|&(tr, r)| (r, sub(&by, s, tr)))
                .collect();
            own.push((
                "body model (ARAM copy)",
                master(&by, chars::SLOT_MODEL[s] as usize),
            ));
            let mut map = Map::new();
            for (r, e) in &own {
                if let Some(e) = e {
                    map.insert(r.to_string(), Value::from(e.id));
                }
            }
            v.models = Some(map);
            let last = own.last().and_then(|x| x.1);
            files.add(
                last,
                &format!("body model (ARAM copy) ({})", chars::SLOT_NAMES[s]),
                Some(s),
            );
        }
        variants.push(v);
        files.add(t, "texture set", Some(s));
        if s != base {
            // the variant's own copies of the packs
            for (tr, role) in MODEL_ROLES {
                files.add(
                    sub(&by, s, tr),
                    &format!("{role} ({})", chars::SLOT_NAMES[s]),
                    Some(s),
                );
            }
        }
    }

    // equipment
    let mut parts = Vec::new();
    // what the viewer can hang on the wrists: "hand", "glove" or "bat"
    let mut attach: BTreeSet<&'static str> = BTreeSet::new();
    for (k, part_role) in PART_ROLES {
        let e = master(&by, chars::ITEMS_BASE + base * 7 + k);
        let mut role = part_role.to_string();
        if let Some(e) = e {
            if let Some(mut m) = model_record(store, Some(e), &role)? {
                let hp = store.poses(e, Some(m.section))?;
                let poses = hp.as_ref().map_or(0, |h| h.count);
                let bat_pose = match &hp {
                    Some(h) => h.bat_pose()?,
                    None => None,
                };
                if bat_pose.is_some() {
                    attach.insert("bat");
                }
                // handless characters hold the bat directly
                if m.meshes.iter().any(|n| n.to_lowercase().contains("bat")) {
                    let side = part_role.split(' ').next().unwrap_or("");
                    role = format!("{side} bat");
                    m.role = role.clone();
                    attach.insert("bat");
                } else {
                    attach.insert(if k < 2 { "hand" } else { "glove" });
                }
                parts.push(PartRecord {
                    model: m,
                    poses,
                    bat_pose,
                });
            }
        }
        files.add(e, &role, Some(base));
    }
    for (k, role) in ITEM_ROLES {
        files.add(
            master(&by, chars::ITEMS_BASE + base * 7 + k),
            role,
            Some(base),
        );
    }
    files.add(
        master(&by, chars::RIGS_BASE + base),
        "skeleton rig",
        Some(base),
    );

    // animation banks
    let mut banks = Vec::new();
    let used = (2..chars::TRACKS).filter_map(|t| Some((t, sub(&by, base, t)?)));
    // the European release has another file for some of them at 50 Hz
    let at_50hz = |id: u64| {
        let mut all = store.entries.iter();
        all.find(|e| e.tag == twins::TAG_50HZ && e.twin == id as i64)
    };
    let used = used.flat_map(|(t, e)| {
        let other = at_50hz(e.id).map(|x| (t, x, " (50 Hz)"));
        [Some((t, e, "")), other].into_iter().flatten()
    });
    for (t, e, rate) in used {
        let key = format!("{}:0", e.id);
        let lb = store.bank(&key)?;
        let names: Vec<String> = lb
            .as_ref()
            .map(|(_, b)| b.sequences.iter().map(|s| s.name.clone()).collect())
            .unwrap_or_default();
        // the placeholders that hold the rest pose for their whole length are
        // listed but cannot be played, so the viewer offers only the rest
        let playable = lb.as_ref().map_or(0, |(_, b)| {
            b.sequences.iter().filter(|s| !anim::is_static(s)).count()
        });
        let cat = bank_category(&names);
        let dev = chars::TRACK_FILES[t];
        let label = if cat.is_empty() {
            format!("{dev}{rate}")
        } else {
            format!("{dev} · {cat}{rate}")
        };
        // sixteen copies of "other01" are a placeholder, not names
        let distinct: HashSet<&str> = names.iter().map(String::as_str).collect();
        let named = !names.iter().all(|n| n.starts_with("sequence ")) && distinct.len() > 1;
        let suffix = if cat.is_empty() {
            ")".to_string()
        } else {
            format!(", {cat})")
        };
        banks.push(BankRecord {
            key,
            entry: e.id,
            track: t - 1,
            category: cat,
            file: dev,
            label,
            sequences: names,
            playable,
            named,
        });
        files.add(
            Some(e),
            &format!("animations {} ({dev}{suffix}{rate}", t - 1),
            Some(base),
        );
    }

    // voice group
    let sounds = match voice_entry(store, cid) {
        Some(voice) => {
            let fi = store.info(voice)?;
            let rec = SoundsRecord {
                entry: voice.id,
                group: fi.group.as_ref().map(|g| g.id),
                samples: fi
                    .audio
                    .iter()
                    .enumerate()
                    .map(|(n, a)| SampleRecord {
                        n,
                        seconds: a.seconds,
                        rate: a.rate,
                        label: a.label.clone().unwrap_or_default(),
                    })
                    .collect(),
                sfx: fi.sfx.clone(),
            };
            files.add(Some(voice), "voice group", None);
            Some(rec)
        }
        None => None,
    };

    let e0 = sub(&by, base, 0);
    Ok(Detail {
        thumb: e0.filter(|e| e.ntex > 0).map(|e| e.id),
        character: c,
        models,
        variants,
        parts,
        banks,
        sounds,
        files: files.0,
        viewer_parts: attach.into_iter().collect(),
    })
}

/// The entry with id `id`; Python `store.get(id)`.
fn entry_of(store: &Store, id: u64) -> Result<&Entry> {
    store.by_id(id).ok_or_else(|| anyhow!("no entry {id}"))
}

/// The body model entry of a variant that has its own, if it has one.
fn model_id(v: &VariantRecord) -> Option<u64> {
    v.models
        .as_ref()
        .and_then(|m| m.get("model"))
        .and_then(Value::as_u64)
}

/// The bank keys a rigged model is animated with.
fn bank_keys(d: &Detail) -> Vec<String> {
    d.banks.iter().map(|b| b.key.clone()).collect()
}

/// Writes a character's models (glb, dae, obj), textures, voice sounds, files
/// and Dolphin texture pack under `dest/<name>/`, for each name in `what`
/// (`models`, `textures`, `dolphin`, `sounds`, `files`). Returns the paths
/// written, in the order Python writes them.
pub fn export(store: &Store, cid: usize, dest: &Path, what: &[&str]) -> Result<Vec<PathBuf>> {
    let has = |w: &str| what.contains(&w);
    let d = detail(store, cid)?;
    let folder = dest.join(file_safe(d.character.name));
    fs::create_dir_all(&folder)?;
    let mut out = Vec::new();

    if has("models") {
        for m in d.models.iter().chain(d.parts.iter().map(|p| &p.model)) {
            let e = entry_of(store, m.entry)?;
            let stem = file_safe(&m.role);
            let rig =
                store.actor(e)?.is_some() && (m.role == "model" || m.role == "low-detail model");
            let opts = ModelOpts {
                rig,
                bank_keys: if rig && m.role == "model" {
                    bank_keys(&d)
                } else {
                    Vec::new()
                },
                ..Default::default()
            };
            let p = folder.join(format!("{stem}.glb"));
            fs::write(&p, &*store.glb(e, m.section, &opts)?)?;
            out.push(p);
            out.extend(store.write_collada(
                e,
                m.section,
                &folder.join(format!("{stem}_dae")),
                &stem,
                &opts,
            )?);
            out.extend(store.extract_models(e, &folder.join(format!("{stem}_obj")), "obj")?);
        }
        for v in &d.variants {
            let name = file_safe(v.name);
            if v.texture_entry.is_some() && !d.models.is_empty() {
                let m = &d.models[0];
                let opts = ModelOpts {
                    variant: Some(v.slot),
                    ..Default::default()
                };
                let p = folder.join(format!("model_{name}.glb"));
                fs::write(
                    &p,
                    &*store.glb(entry_of(store, m.entry)?, m.section, &opts)?,
                )?;
                out.push(p);
            } else if let Some(id) = model_id(v) {
                // a variant on its own body model, rigged and animated like the base
                let e = entry_of(store, id)?;
                let rig = store.actor(e)?.is_some();
                let section = store
                    .models(e)?
                    .first()
                    .ok_or_else(|| anyhow!("entry {id} has no model"))?
                    .section;
                let opts = ModelOpts {
                    rig,
                    bank_keys: if rig { bank_keys(&d) } else { Vec::new() },
                    ..Default::default()
                };
                let p = folder.join(format!("model_{name}.glb"));
                fs::write(&p, &*store.glb(e, section, &opts)?)?;
                out.push(p);
            }
        }
    }

    if has("textures") {
        if let Some(m) = d.models.first() {
            out.extend(store.extract_textures(
                entry_of(store, m.entry)?,
                &folder.join("textures"),
                false,
            )?);
        }
        for v in &d.variants {
            let name = file_safe(v.name);
            if let Some(t) = v.texture_entry {
                out.extend(store.extract_textures(
                    entry_of(store, t)?,
                    &folder.join(format!("textures_{name}")),
                    false,
                )?);
            } else if let Some(id) = model_id(v) {
                out.extend(store.extract_textures(
                    entry_of(store, id)?,
                    &folder.join(format!("textures_{name}")),
                    false,
                )?);
            }
        }
    }

    if has("dolphin") {
        // every texture the character's files carry, named for a Dolphin custom-texture pack
        let pack = dest.join("dolphin").join(store.dolphin_id());
        for f in &d.files {
            if f.textures > 0 {
                out.extend(store.extract_textures(entry_of(store, f.entry)?, &pack, true)?);
            }
        }
    }

    if has("sounds") {
        if let Some(s) = &d.sounds {
            out.extend(store.extract_audio(
                entry_of(store, s.entry)?,
                &folder.join("sounds"),
                None,
            )?);
        }
    }

    if has("files") {
        for f in &d.files {
            let e = entry_of(store, f.entry)?;
            let p = folder.join("files").join(store.file_name(e, None));
            if let Some(parent) = p.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&p, &*store.data(e)?)?;
            out.push(p);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn character_list_is_the_game_order() {
        let ids = character_ids();
        assert_eq!(ids.len(), 32);
        assert_eq!(
            ids.iter().take(3).map(|c| c.name).collect::<Vec<_>>(),
            ["Mario", "Luigi", "Donkey Kong"]
        );
        // Toad's five colours are five slots of one character
        let toad = &ids[13];
        assert_eq!(toad.name, "Toad");
        assert_eq!(
            toad.slots.iter().map(|s| s.name).collect::<Vec<_>>(),
            [
                "Toad (red)",
                "Toad (blue)",
                "Toad (yellow)",
                "Toad (green)",
                "Toad (purple)"
            ]
        );
    }

    #[test]
    fn file_names_fold_runs_of_other_characters() {
        assert_eq!(file_safe("Donkey Kong"), "Donkey_Kong");
        assert_eq!(file_safe("low-detail model"), "low-detail_model");
        assert_eq!(file_safe("a  (b)  c.glb"), "a_b_c.glb");
        assert_eq!(file_safe("Bowser's Jr"), "Bowser_s_Jr");
    }

    #[test]
    fn category_is_the_most_common_letter_then_the_first() {
        let names = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<String>>();
        assert_eq!(
            bank_category(&names(&["b00_wa_000", "b01_x", "r00_y"])),
            "batting"
        );
        assert_eq!(
            bank_category(&names(&["r00_a", "b00_a", "b01_a", "r01_a"])),
            "running"
        );
        assert_eq!(bank_category(&names(&["other01", "b0_x"])), "");
        assert_eq!(bank_category(&names(&["x00_a"])), "");
    }

    #[test]
    fn unknown_character_is_a_key_error() {
        assert_eq!(NoCharacter(40).to_string(), "no character 40");
    }
}
