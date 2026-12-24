//! Port of zzzzdat/clone.py: character cloning, making one playable slot use another character's files.
//!
//! After DrSeil's recipe (mssb-dtk, feat/character-cloning-texture-decoupling),
//! which was verified in-game with no code patches. A slot is defined by five
//! tables in main.dol (see chars.py):
//!
//! * the 19 sub-file descriptors (model, equipment, 17 animation banks), streamed
//!   from ZZZZ.dat on demand;
//! * the master descriptors, offsets inside the 4.4 MB chunk that is copied to
//!   ARAM at boot: the standalone body model, 7 sub-items (hands, bats, grips)
//!   and the skeleton rig;
//! * the glove attachment index (u16 per slot, selects the wrist bones).
//!
//! Cloning source S onto target T rewrites T's descriptors to describe S's data.
//! Two flavours:
//!
//! * **share** - T's descriptors simply point at S's bytes; nothing is written to
//!   the archive. Both slots are then one set of files, so editing a texture on
//!   one changes the other.
//! * **copy** (default) - the 19 sub-files are duplicated at the end of ZZZZ.dat
//!   so T can be retextured independently. The ARAM chunk is packed tightly and
//!   is loaded as a whole, so the body model and rig are copied *in place* over
//!   T's old ones only when the compressed source fits T's span; otherwise they
//!   are shared. The 7 sub-items are always shared (as in DrSeil's tool).
//!
//! Everything touched is backed up in the editor journal under "_clones" so
//! `restore` puts the DOL, the glove table and any in-place ARAM bytes back
//! exactly. The appended copies go too when nothing was written after them; otherwise they
//! stay behind, which is harmless, like appended replacements.
//! Bat-swing style lives in RAM the game fills at runtime and is not part of
//! the tables, so it is left alone.
//!
//! Differs from the Python in one place: the DOL is read once per cloner and
//! the table offsets come from that copy (its header never changes), where
//! Python re-reads main.dol for every descriptor. The results are the same.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;

use anyhow::{anyhow, Result};
use serde::Serialize;
use serde_json::{json, Map, Value};

use crate::chars;
use crate::edit::{
    dol_offset_in, edit_error, hex, parse_hex, put_at, read_at, unhex, write_at, Editor, Ref,
    SECTOR,
};
use crate::layout;

/// Where the index numbers a clone's copied files from, and how many numbers each slot has.
pub const CLONE_ID_BASE: u64 = crate::store::CLONE_ID_BASE;
const COPY_IDS: u64 = 64;

/// Keeps the low 28 bits of a record's size word (the flags sit above them).
const SIZE_MASK: u64 = 0x0FFF_FFFF;

/// 54-entry descriptor tables in menus.rel, one record per slot in roster order:
/// the captain-select packs (two tables point at the same files) and a second
/// pack set used by the other menus. Offsets are absolute in ZZZZ.dat.
pub const MENU_TABLES: [(&str, &str, u64); 3] = [
    ("menus", ".data", 0x12EC0),
    ("menus", ".data", 0x241C),
    ("menus", ".data", 0x2FA60),
];

/// The descriptor for `slot` in the menu table at `base`.
pub fn menu_ref(base: u64, slot: u64) -> Ref {
    Ref {
        module: "menus".to_string(),
        section: ".data".to_string(),
        addr: base + slot * 16,
    }
}

/// The index's reference string for a menu descriptor.
pub fn menu_ref_string(base: u64, slot: u64) -> String {
    let mut s = format!("menus:.data:{:#x} lbl_2_data_{base:X}", base + slot * 16);
    if slot != 0 {
        s.push_str(&format!("+{:#x}", slot * 16));
    }
    s
}

/// Descriptor addresses that define a slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotVas {
    pub subfiles: Vec<u64>,
    pub body: u64,
    pub body_shared: Vec<usize>,
    pub texture_set: Option<u8>,
    pub slot_entry: u64,
    pub items: Vec<u64>,
    pub rig: u64,
    pub glove: u64,
}

/// The descriptor addresses of `slot`, or `None` past the last slot.
pub fn slot_vas(slot: usize) -> Option<SlotVas> {
    let model = *chars::SLOT_MODEL.get(slot)?;
    let master = chars::master_va();
    let subfiles = chars::subfiles_va();
    let slot64 = slot as u64;
    Some(SlotVas {
        subfiles: (0..chars::TRACKS as u64)
            .map(|t| subfiles + (slot64 * chars::TRACKS as u64 + t) * 16)
            .collect(),
        body: master + model as u64 * 16,
        body_shared: chars::MODEL_SLOTS
            .get(&model)
            .map(|v| v.iter().copied().filter(|&s| s != slot).collect())
            .unwrap_or_default(),
        texture_set: chars::SLOT_TEXTURE_SET[slot],
        slot_entry: chars::slot_table_va() + slot64 * 2,
        items: (0..7)
            .map(|k| master + (chars::ITEMS_BASE as u64 + slot64 * 7 + k) * 16)
            .collect(),
        rig: master + (chars::RIGS_BASE as u64 + slot64) * 16,
        glove: chars::glove_va() + slot64 * 2,
    })
}

/// A 16-byte descriptor from its four big-endian words (Python `REC.pack`).
fn pack(vals: [u64; 4]) -> Result<[u8; 16]> {
    let mut out = [0u8; 16];
    for (i, v) in vals.iter().enumerate() {
        let w = u32::try_from(*v).map_err(|_| anyhow!("argument out of range"))?;
        out[i * 4..i * 4 + 4].copy_from_slice(&w.to_be_bytes());
    }
    Ok(out)
}

/// The four big-endian words of a descriptor at `o` (Python `REC.unpack_from`).
fn unpack(d: &[u8], o: usize) -> Result<[u64; 4]> {
    let Some(b) = d.get(o..o + 16) else {
        return Err(anyhow!("descriptor at {o:#x} is past the end of the data"));
    };
    let mut out = [0u64; 4];
    for (i, w) in out.iter_mut().enumerate() {
        *w = u32::from_be_bytes([b[i * 4], b[i * 4 + 1], b[i * 4 + 2], b[i * 4 + 3]]) as u64;
    }
    Ok(out)
}

/// A big-endian u16 at `o`.
fn u16_at(d: &[u8], o: usize) -> Result<u16> {
    match d.get(o..o + 2) {
        Some(b) => Ok(u16::from_be_bytes([b[0], b[1]])),
        None => Err(anyhow!(
            "read of 2 bytes at {o:#x} is past the end of the data"
        )),
    }
}

/// The records `clone_slot` points somewhere else: sub-files, items, rig and menu packs,
/// and the body model when the clone takes that over too.
/// The same position in two slots' lists is the same file.
fn slot_refs(v: &SlotVas, body: bool) -> Vec<Ref> {
    let slot = (v.glove - chars::glove_va()) / 2;
    let dol = v.subfiles.iter().chain(&v.items);
    let mut out: Vec<Ref> = dol
        .chain([&v.rig])
        .chain(body.then_some(&v.body))
        .map(|&addr| Ref {
            module: "dol".to_string(),
            section: ".data".to_string(),
            addr,
        })
        .collect();
    out.extend(MENU_TABLES.iter().map(|(_, _, base)| menu_ref(*base, slot)));
    out
}

/// Whether a journal entry repoints any of `refs`.
fn names_any(v: &Value, refs: &[Ref]) -> bool {
    let has = |r: &Ref| {
        v.get("descriptors")
            .is_some_and(|d| d.get(r.key()).is_some())
    };
    refs.iter().any(has)
}

/// What `Cloner::clone_slot` did. Field order is the order Python's dict has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CloneResult {
    pub source: usize,
    pub target: usize,
    pub copy: bool,
    pub copied: usize,
    pub notes: Vec<String>,
    pub inplace: Vec<String>,
    pub shared: usize,
    pub appended_bytes: u64,
}

/// One row of `slot_table`: a slot's name and clone state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SlotRow {
    pub slot: usize,
    pub name: String,
    pub clone_of: Option<u64>,
    pub clone_of_name: Option<String>,
    pub copy: Option<bool>,
    pub inplace: usize,
}

/// Clones slots by rewriting the DOL tables (and the menus' REL) of an editor's game.
pub struct Cloner<'a> {
    ed: &'a mut Editor,
    dol: Vec<u8>,
}

impl<'a> Cloner<'a> {
    /// Starts a cloner on an editor; the DOL is read once, as Python does.
    pub fn new(ed: &'a mut Editor) -> Result<Cloner<'a>> {
        let dol = fs::read(&ed.dol)?;
        Ok(Cloner { ed, dol })
    }

    // -------------------------------------------------------------- helpers --

    fn rec(&self, va: u64) -> Result<[u64; 4]> {
        unpack(&self.dol, dol_offset_in(&self.dol, va)? as usize)
    }

    fn put(&mut self, va: u64, rec: &[u8]) -> Result<()> {
        let o = dol_offset_in(&self.dol, va)? as usize;
        put_at(&mut self.dol, o, rec)
    }

    fn u16(&self, va: u64) -> Result<u16> {
        u16_at(&self.dol, dol_offset_in(&self.dol, va)? as usize)
    }

    /// Bytes available to a master entry before the next one starts.
    fn aram_span(&self, va: u64) -> Result<u64> {
        let [_, _, off, cs] = self.rec(va)?;
        let mut starts = BTreeSet::new();
        for i in 0..chars::master_entries() as u64 {
            starts.insert(self.rec(chars::master_va() + i * 16)?[2]);
        }
        Ok(match starts.iter().find(|&&s| s > off) {
            Some(nxt) => nxt - off,
            None => cs,
        })
    }

    /// Whether another master entry uses the bytes of the one at `va`. Some slots share a rig.
    fn aram_shared(&self, va: u64) -> Result<bool> {
        let off = self.rec(va)?[2];
        for i in 0..chars::master_entries() as u64 {
            let other = chars::master_va() + i * 16;
            if other != va && self.rec(other)?[2] == off {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Appends `blob` to ZZZZ.dat on a sector boundary and returns its offset.
    fn append(&mut self, blob: &[u8]) -> Result<u64> {
        let end = fs::metadata(&self.ed.archive)?.len();
        let off = end.div_ceil(SECTOR) * SECTOR;
        let mut padded = blob.to_vec();
        padded.resize(
            (blob.len() as u64).div_ceil(SECTOR) as usize * SECTOR as usize,
            0,
        );
        write_at(&self.ed.archive, off, &padded)?;
        Ok(off)
    }

    fn read(&self, off: u64, size: u64) -> Result<Vec<u8>> {
        read_at(&self.ed.archive, off, size as usize)
    }

    /// The journal's `_clones` map (empty when there are none).
    fn clones(&self) -> Map<String, Value> {
        self.ed
            .journal
            .get("_clones")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default()
    }

    // ---------------------------------------------------------------- clone --

    /// Points slot `target` at slot `source`'s files. See the module docs.
    pub fn clone_slot(&mut self, source: usize, target: usize, copy: bool) -> Result<CloneResult> {
        if source >= chars::SLOTS || target >= chars::SLOTS {
            return edit_error("slots are 0..53");
        }
        if source == target {
            return edit_error("source and target are the same slot");
        }
        if chars::REPOINTED_BY_RATE.contains(&target) && layout::current().key == layout::RATE_KEY {
            return edit_error(format!(
                "{} can't play as another character in the European version: when it starts, the \
                 game puts some of this character's own animations back, for 50 or 60 Hz",
                chars::SLOT_NAMES[target]
            ));
        }
        // the clone would keep records that can name a place in the longer part
        if crate::aram::journal_record(&self.ed.journal).is_some() {
            return edit_error(
                "a character file has outgrown its place in the ARAM chunk, and slots can't be \
                 cloned while the chunk is longer: restore that file first",
            );
        }
        if self.clones().contains_key(&target.to_string()) {
            return edit_error(format!(
                "slot {target} ({}) is already a clone; restore it first",
                chars::SLOT_NAMES[target]
            ));
        }
        let (Some(s), Some(t)) = (slot_vas(source), slot_vas(target)) else {
            return edit_error("slots are 0..53");
        };
        if !copy && self.clones().contains_key(&source.to_string()) {
            return edit_error(format!(
                "slot {source} ({}) is itself a clone: copy its files, or clone the character it plays as",
                chars::SLOT_NAMES[source]
            ));
        }
        // The slot table (model << 8 | texture set) is what selects the ARAM body
        // model and recolour, so the target simply takes the source's entry. In
        // copy mode the source body is additionally written over the target's own
        // model when nothing else uses that model and the source has no recolour,
        // so the copy keeps its own bytes; otherwise the model is shared.
        let own_copy = copy && t.body_shared.is_empty() && s.texture_set.is_none();
        let own = slot_refs(&t, own_copy);
        if self.edits().iter().any(|(_, v)| names_any(v, &own)) {
            return edit_error(format!(
                "files of slot {target} ({}) are changed: restore them first",
                chars::SLOT_NAMES[target]
            ));
        }
        let glove_before = self.u16(t.glove)?;
        let slot_entry_before = self.u16(t.slot_entry)?;
        let mut notes: Vec<String> = Vec::new();
        if !own_copy {
            notes.push(format!(
                "ARAM body model shared with the source{}",
                if s.texture_set.is_some() {
                    " (its recolour included)"
                } else {
                    ""
                }
            ));
        }
        let aram_keys: Vec<&str> = if own_copy {
            vec!["body", "rig"]
        } else {
            vec!["rig"]
        };
        let aram_vas: Vec<u64> = aram_keys
            .iter()
            .map(|k| if *k == "body" { t.body } else { t.rig })
            .collect();
        let mut backup: Map<String, Value> = Map::new();
        for va in t
            .subfiles
            .iter()
            .copied()
            .chain(aram_vas.iter().copied())
            .chain(t.items.iter().copied())
        {
            let rec = pack(self.rec(va)?)?;
            backup.insert(format!("{va:#x}"), Value::String(hex(&rec)));
        }

        // 19 sub-files
        let length_before = fs::metadata(&self.ed.archive)?.len();
        let mut copied: Vec<Value> = Vec::new();
        let mut shared: Vec<Value> = Vec::new();
        let mut inplace: Vec<Value> = Vec::new();
        for (sva, tva) in s.subfiles.iter().zip(t.subfiles.iter()) {
            let [p, fs_word, off, cs] = self.rec(*sva)?;
            if copy {
                let blob = self.read(off, cs)?;
                let new_off = self.append(&blob)?;
                self.put(*tva, &pack([p, fs_word, new_off, cs])?)?;
                copied.push(json!({
                    "va": format!("{tva:#x}"),
                    "src": self.stock_offset(off),
                    "offset": new_off,
                    "disc_size": cs,
                    "size": fs_word & SIZE_MASK,
                }));
            } else {
                self.put(*tva, &pack([p, fs_word, off, cs])?)?;
                shared.push(json!({"va": format!("{tva:#x}"), "src": self.stock_offset(off)}));
            }
        }

        // body model and rig in the ARAM chunk
        let aram = chars::aram_chunk();
        let mut aram_writes: Vec<(u64, Vec<u8>)> = Vec::new();
        for key in &aram_keys {
            let (sva, tva) = if *key == "body" {
                (s.body, t.body)
            } else {
                (s.rig, t.rig)
            };
            let [p, fs_word, off, cs] = self.rec(sva)?;
            let [_, _, toff, _] = self.rec(tva)?;
            if copy && cs <= self.aram_span(tva)? && !self.aram_shared(tva)? {
                let old = self.read(aram + toff, self.aram_span(tva)?)?;
                let bak_name = format!("clone_{target}_{key}.bin");
                fs::write(self.ed.backup_dir.join(&bak_name), &old)?;
                let blob = self.read(aram + off, cs)?;
                let pad = old
                    .len()
                    .checked_sub(blob.len())
                    .ok_or_else(|| anyhow!("negative count"))?;
                let mut out = blob;
                out.resize(out.len() + pad, 0);
                aram_writes.push((aram + toff, out));
                self.put(tva, &pack([p, fs_word, toff, cs])?)?;
                inplace.push(json!({
                    "va": format!("{tva:#x}"),
                    "src": aram + off,
                    "offset": aram + toff,
                    "disc_size": cs,
                    "size": fs_word & SIZE_MASK,
                    "backup": bak_name,
                    "span": old.len(),
                }));
            } else {
                self.put(tva, &pack([p, fs_word, off, cs])?)?;
                shared.push(json!({"va": format!("{tva:#x}"), "src": aram + off}));
            }
        }
        for (sva, tva) in s.items.iter().zip(t.items.iter()) {
            let [p, fs_word, off, cs] = self.rec(*sva)?;
            self.put(*tva, &pack([p, fs_word, off, cs])?)?;
            shared.push(json!({"va": format!("{tva:#x}"), "src": aram + off}));
        }

        // menu packs (captain select and the other menus) in menus.rel
        let mut menu_writes: Vec<(Ref, Vec<u8>)> = Vec::new();
        let mut copied_by_src: BTreeMap<u64, u64> = BTreeMap::new();
        for (module, section, base) in MENU_TABLES {
            let sref = menu_ref(base, source as u64);
            let tref = menu_ref(base, target as u64);
            let srec = self.ed.read_descriptor(&sref)?;
            let trec = self.ed.read_descriptor(&tref)?;
            let [p, fs_word, off, cs] = unpack(&srec, 0)?;
            let mut entry = Map::new();
            entry.insert("ref".into(), json!(menu_ref_string(base, target as u64)));
            entry.insert("module".into(), json!(module));
            entry.insert("section".into(), json!(section));
            entry.insert("addr".into(), json!(tref.addr));
            entry.insert("backup".into(), json!(hex(&trec)));
            entry.insert("src".into(), json!(self.stock_offset(off)));
            if copy {
                let new_off = match copied_by_src.get(&off) {
                    Some(o) => *o,
                    None => {
                        let blob = self.read(off, cs)?;
                        let o = self.append(&blob)?;
                        copied_by_src.insert(off, o);
                        o
                    }
                };
                menu_writes.push((tref, pack([p, fs_word, new_off, cs])?.to_vec()));
                entry.insert("offset".into(), json!(new_off));
                entry.insert("disc_size".into(), json!(cs));
                entry.insert("size".into(), json!(fs_word & SIZE_MASK));
                copied.push(Value::Object(entry));
            } else {
                menu_writes.push((tref, srec));
                shared.push(Value::Object(entry));
            }
        }
        let menu_count = menu_writes.len();

        // glove attachment
        let g = self.u16(s.glove)?;
        let o = dol_offset_in(&self.dol, t.glove)? as usize;
        put_at(&mut self.dol, o, &g.to_be_bytes())?;
        // slot table: model + texture set (keep the target's own model when it was copied in place)
        let mut sv = self.u16(s.slot_entry)?;
        if own_copy {
            sv = ((chars::SLOT_MODEL[target] as u16) << 8) | 0xFF;
        }
        let o = dol_offset_in(&self.dol, t.slot_entry)? as usize;
        put_at(&mut self.dol, o, &sv.to_be_bytes())?;
        let appended_bytes: u64 = copied
            .iter()
            .map(|c| {
                c.get("disc_size")
                    .and_then(Value::as_u64)
                    .unwrap_or(0)
                    .div_ceil(SECTOR)
                    * SECTOR
            })
            .sum();
        let inplace_vas: Vec<String> = inplace
            .iter()
            .filter_map(|x| x.get("va").and_then(Value::as_str).map(str::to_string))
            .collect();
        let result = CloneResult {
            source,
            target,
            copy,
            copied: copied.len(),
            notes: notes.clone(),
            inplace: inplace_vas,
            shared: shared.len(),
            appended_bytes,
        };
        let mut rec = Map::new();
        rec.insert("source".into(), json!(source));
        rec.insert("copy".into(), json!(copy));
        rec.insert("backup".into(), Value::Object(backup));
        rec.insert("glove".into(), json!(format!("{glove_before:04x}")));
        rec.insert("copied".into(), Value::Array(copied));
        rec.insert("shared".into(), Value::Array(shared));
        rec.insert("inplace".into(), Value::Array(inplace));
        rec.insert("notes".into(), json!(notes));
        rec.insert(
            "slot_entry".into(),
            json!(format!("{slot_entry_before:04x}")),
        );
        rec.insert("menu_writes".into(), json!(menu_count));
        // how long the archive was before and after the copies
        let length_after = fs::metadata(&self.ed.archive)?.len();
        rec.insert("grew".into(), json!([length_before, length_after]));
        self.ed
            .journal
            .entry("_clones".to_string())
            .or_insert_with(|| Value::Object(Map::new()))
            .as_object_mut()
            .ok_or_else(|| anyhow!("journal _clones is not an object"))?
            .insert(target.to_string(), Value::Object(rec));
        self.share_edits(&slot_refs(&s, own_copy), &slot_refs(&t, own_copy), copy)?;
        self.drop_copy_edits(target)?;
        // the journal goes first, so the clone can be undone if a write fails or is cut short
        self.ed.save()?;
        if let Err(err) = self.write_clone(&aram_writes, &menu_writes) {
            self.restore(target)?;
            return Err(err);
        }
        Ok(result)
    }

    fn write_clone(
        &mut self,
        aram_writes: &[(u64, Vec<u8>)],
        menu_writes: &[(Ref, Vec<u8>)],
    ) -> Result<()> {
        for (off, data) in aram_writes {
            write_at(&self.ed.archive, *off, data)?;
        }
        fs::write(&self.ed.dol, &self.dol)?;
        self.ed.write_descriptors(menu_writes)?;
        // the REL repack updates the DOL's aaaa.dat descriptor
        self.dol = fs::read(&self.ed.dol)?;
        // and its backup is on record
        self.ed.save()
    }

    /// The journal's changed files: everything but its own `_` records.
    fn edits(&self) -> Vec<(String, Value)> {
        let j = self.ed.journal.iter();
        j.filter(|(k, _)| !k.starts_with('_'))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }

    /// A changed file the target now shares belongs to both slots: restoring it has to point
    /// the target at the original too. `self.dol` already holds the target's new records.
    fn share_edits(&mut self, s: &[Ref], t: &[Ref], copy: bool) -> Result<()> {
        let pairs = s.iter().zip(t);
        for (sref, tref) in pairs {
            // a copied file has a record of its own that no longer names the source's bytes
            let shared = if sref.module == "dol" {
                self.rec(sref.addr)?[2] == self.rec(tref.addr)?[2]
            } else {
                !copy
            };
            if !shared {
                continue;
            }
            for (_, v) in self.ed.journal.iter_mut() {
                let known = v
                    .get("descriptors")
                    .and_then(|d| d.get(sref.key()))
                    .cloned();
                let Some(original) = known else { continue };
                v["descriptors"][tref.key()] = original;
                if let Some(refs) = v["refs"].as_array_mut() {
                    refs.push(tref.to_json());
                }
            }
        }
        Ok(())
    }

    /// Where a file was before it was changed: what the index knows it by.
    fn stock_offset(&self, off: u64) -> u64 {
        let at = |v: &Value, k: &str| v.get(k)?.get("offset")?.as_u64();
        let edits = self.edits();
        let edit = edits.iter().find(|(_, v)| at(v, "current") == Some(off));
        edit.and_then(|(_, v)| at(v, "original")).unwrap_or(off)
    }

    /// Forgets changes made to the copies of an earlier clone in this slot.
    fn drop_copy_edits(&mut self, target: usize) -> Result<()> {
        let first = CLONE_ID_BASE + target as u64 * COPY_IDS;
        for (k, _) in self.edits() {
            if k.parse()
                .is_ok_and(|id: u64| (first..first + COPY_IDS).contains(&id))
            {
                self.drop_edit(&k)?;
            }
        }
        Ok(())
    }

    fn drop_edit(&mut self, key: &str) -> Result<()> {
        self.ed.journal.shift_remove(key);
        match fs::remove_file(self.ed.backup_dir.join(format!("{key}.bin"))) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    /// The slot's records are its own again, so no changed file may hold on to them.
    fn unshare_edits(&mut self, target: usize, rec: &Value) -> Result<()> {
        let Some(t) = slot_vas(target) else {
            return Ok(());
        };
        // the body's record is this slot's own only when the clone took it over
        let body = rec["backup"].get(format!("{:#x}", t.body)).is_some();
        let own = slot_refs(&t, body);
        for (k, _) in self.edits() {
            let Some(v) = self.ed.journal.get_mut(&k) else {
                continue;
            };
            let Some(refs) = v["refs"].as_array_mut() else {
                continue;
            };
            let before = refs.len();
            refs.retain(|r| !own.iter().any(|o| o.to_json() == *r));
            let (after, dropped) = (refs.len(), before != refs.len());
            if let Some(d) = v["descriptors"].as_object_mut().filter(|_| dropped) {
                d.retain(|k, _| !own.iter().any(|o| o.key() == *k));
            }
            if dropped && after == 0 {
                self.drop_edit(&k)?;
            }
        }
        self.drop_copy_edits(target)
    }

    /// Undoes `clone_slot` for `target`.
    pub fn restore(&mut self, target: usize) -> Result<()> {
        let Some(rec) = self.clones().get(&target.to_string()).cloned() else {
            return edit_error(format!("slot {target} is not a clone"));
        };
        // bytes copied into this slot's place go away, so no other clone may be using them
        let offsets = |v: &Value, list: &str, field: &str| -> Vec<u64> {
            let xs = v.get(list).and_then(Value::as_array).into_iter().flatten();
            xs.filter_map(|x| x.get(field).and_then(Value::as_u64))
                .collect()
        };
        let places = offsets(&rec, "inplace", "offset");
        for (other, c) in &self.clones() {
            if offsets(c, "shared", "src")
                .iter()
                .any(|o| places.contains(o))
            {
                return edit_error(format!(
                    "slot {other} uses files of this clone: restore that slot first"
                ));
            }
        }
        if let Some(backup) = rec.get("backup").and_then(Value::as_object) {
            for (va, hx) in backup {
                let va = parse_hex(va)?;
                let bytes = unhex(hx.as_str().unwrap_or(""))?;
                self.put(va, &bytes)?;
            }
        }
        let mut menu_writes: Vec<(Ref, Vec<u8>)> = Vec::new();
        for list in ["copied", "shared"] {
            let items = rec
                .get(list)
                .and_then(Value::as_array)
                .into_iter()
                .flatten();
            for x in items {
                if let Some(module) = x.get("module").and_then(Value::as_str) {
                    let section = x.get("section").and_then(Value::as_str).unwrap_or("");
                    let addr = x.get("addr").and_then(Value::as_u64).unwrap_or(0);
                    let backup = unhex(x.get("backup").and_then(Value::as_str).unwrap_or(""))?;
                    menu_writes.push((
                        Ref {
                            module: module.to_string(),
                            section: section.to_string(),
                            addr,
                        },
                        backup,
                    ));
                }
            }
        }
        let glove = parse_hex(rec.get("glove").and_then(Value::as_str).unwrap_or(""))? as u16;
        let o = dol_offset_in(&self.dol, chars::glove_va() + target as u64 * 2)? as usize;
        put_at(&mut self.dol, o, &glove.to_be_bytes())?;
        if let Some(se) = rec.get("slot_entry").and_then(Value::as_str) {
            let v = parse_hex(se)? as u16;
            let o = dol_offset_in(&self.dol, chars::slot_table_va() + target as u64 * 2)? as usize;
            put_at(&mut self.dol, o, &v.to_be_bytes())?;
        }
        let mut used = Vec::new();
        if let Some(inplace) = rec.get("inplace").and_then(Value::as_array) {
            for x in inplace {
                let name = x.get("backup").and_then(Value::as_str).unwrap_or("");
                let off = x.get("offset").and_then(Value::as_u64).unwrap_or(0);
                let bak = self.ed.backup_dir.join(name);
                let data = fs::read(&bak)?;
                write_at(&self.ed.archive, off, &data)?;
                used.push(bak);
            }
        }
        fs::write(&self.ed.dol, &self.dol)?;
        self.ed.write_descriptors(&menu_writes)?;
        self.dol = fs::read(&self.ed.dol)?;
        self.unshare_edits(target, &rec)?;
        if let Some(clones) = self
            .ed
            .journal
            .get_mut("_clones")
            .and_then(Value::as_object_mut)
        {
            clones.shift_remove(&target.to_string());
        }
        let menus_left = self.clones().values().any(|c| {
            ["copied", "shared"].iter().any(|k| {
                c.get(*k).and_then(Value::as_array).is_some_and(|xs| {
                    xs.iter()
                        .any(|x| x.get("module").and_then(Value::as_str) == Some("menus"))
                })
            })
        });
        if !menus_left {
            self.ed.maybe_unbackup_rel("menus")?;
        }
        self.ed.save()?;
        // only now, so an undo cut short can be run again
        for bak in used {
            let _ = fs::remove_file(bak);
        }
        self.cut_copies(&rec);
        Ok(())
    }

    /// Takes this clone's copies off the end of the archive, if nothing was written after
    /// them. The clone alone wrote that part, and a slot that was cloned from this one has
    /// copies of its own. The copies do no harm, so failing here is no error.
    fn cut_copies(&self, rec: &Value) {
        let at = |i: usize| rec["grew"][i].as_u64();
        let (Some(before), Some(after)) = (at(0), at(1)) else {
            return; // cloned with an older version
        };
        let now = fs::metadata(&self.ed.archive).map(|m| m.len());
        if before < after && now.is_ok_and(|n| n == after) {
            if let Ok(f) = fs::OpenOptions::new().write(true).open(&self.ed.archive) {
                let _ = f.set_len(before);
            }
        }
    }
}

/// One row per slot for the UI: name and clone state.
pub fn slot_table(editor: Option<&Editor>) -> Vec<SlotRow> {
    let clones = editor
        .and_then(|e| e.journal.get("_clones"))
        .and_then(Value::as_object);
    chars::SLOT_NAMES
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let c = clones.and_then(|m| m.get(&i.to_string()));
            let source = c.and_then(|c| c.get("source")).and_then(Value::as_u64);
            SlotRow {
                slot: i,
                name: name.to_string(),
                clone_of: source,
                clone_of_name: source
                    .and_then(|s| chars::SLOT_NAMES.get(s as usize))
                    .map(|n| n.to_string()),
                copy: c.and_then(|c| c.get("copy")).and_then(Value::as_bool),
                inplace: c
                    .and_then(|c| c.get("inplace"))
                    .and_then(Value::as_array)
                    .map_or(0, Vec::len),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_strings_match_python() {
        assert_eq!(
            menu_ref_string(0x12EC0, 0),
            "menus:.data:0x12ec0 lbl_2_data_12EC0"
        );
        assert_eq!(
            menu_ref_string(0x241C, 2),
            "menus:.data:0x243c lbl_2_data_241C+0x20"
        );
        assert_eq!(menu_ref(0x2FA60, 1).addr, 0x2FA70);
    }

    #[test]
    fn slot_addresses_follow_the_tables() {
        let _g = crate::layout::test_lock();
        crate::layout::use_layout(&crate::layout::Layout::us());
        let s = slot_vas(2).unwrap();
        assert_eq!(s.subfiles.len(), chars::TRACKS);
        assert_eq!(
            s.subfiles[0],
            chars::subfiles_va() + 2 * chars::TRACKS as u64 * 16
        );
        assert_eq!(s.rig, chars::master_va() + (432 + 2) * 16);
        assert_eq!(s.items[6], chars::master_va() + (54 + 2 * 7 + 6) * 16);
        assert_eq!(s.glove, chars::glove_va() + 4);
        assert!(slot_vas(chars::SLOTS).is_none());
    }

    #[test]
    fn descriptor_words_round_trip() {
        let rec = pack([0x0B04, 0x4000_0100, 0x1234, 0xABCD]).unwrap();
        assert_eq!(
            unpack(&rec, 0).unwrap(),
            [0x0B04, 0x4000_0100, 0x1234, 0xABCD]
        );
        assert!(pack([1u64 << 32, 0, 0, 0]).is_err());
        assert!(unpack(&rec[..8], 0).is_err());
    }

    #[test]
    fn slot_table_with_no_editor_has_no_clones() {
        let rows = slot_table(None);
        assert_eq!(rows.len(), chars::SLOTS);
        assert!(rows.iter().all(|r| r.clone_of.is_none() && r.inplace == 0));
        assert_eq!(rows[0].name, chars::SLOT_NAMES[0]);
    }
}
