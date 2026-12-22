//! Growing the ARAM chunk.
//!
//! The game reads one stretch of ZZZZ.dat into sound memory whole when it starts:
//! the characters' models, hands and selection-screen animations. A table in
//! main.dol says where each file is inside it (`AramCharacterFiles`), one record
//! gives the stretch's place and size (`aramCharacterPackFile`), and
//! `initAramCharacterFileCache` asks for that much memory with the size written in
//! its code.
//!
//! A file that outgrows its place goes after the chunk's end, and the chunk is made
//! longer. The files that follow it in ZZZZ.dat move to the end of the archive to
//! make room. The start stays where it is, so nothing else in the chunk moves.
//!
//! Sound memory has 8,372,224 bytes besides MusyX's own. The chunk takes 5,072,384,
//! the stadium read ahead 971,840 and the copy of the save file 65,536. Movies
//! stream through whatever is left, so the chunk can take about half of that:
//! [`MAX_GROWTH`].

use std::path::PathBuf;

use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};

use crate::edit::{edit_error, hex, read_at, unhex, write_at, Editor, Ref, SECTOR};
use crate::index::{index_path_for, load_index, Entry};

/// The most bytes that can be added to the chunk.
pub const MAX_GROWTH: u64 = 1 << 20;
/// The most the whole chunk may take. A build may have made it longer already.
const MAX_CHUNK: u64 = 0x4D_6600 + MAX_GROWTH;
/// Files in the chunk start 32 bytes apart at least.
pub const ALIGN: u64 = 32;
/// The journal's record of a chunk that has grown.
const KEY: &str = "_chunk";

fn word(d: &[u8], at: usize) -> Option<u32> {
    let b = d.get(at..at + 4)?;
    Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

fn put(d: &mut [u8], at: usize, v: u32) {
    d[at..at + 4].copy_from_slice(&v.to_be_bytes());
}

/// The halves `lis` and `addi` load a number with. `addi` takes away 0x10000 when its
/// half has the top bit set, so `lis` has one more then.
fn halves(v: u32) -> (u32, u32) {
    (v.wrapping_add(0x8000) >> 16, v & 0xFFFF)
}

/// Where the code loads `size`: a `lis` and the `addi` that follows it on the same
/// register. An error when that isn't exactly one place.
pub fn find_size_code(dol: &[u8], size: u32) -> Result<(usize, usize)> {
    let (hi, lo) = halves(size);
    let mut found = Vec::new();
    for at in (0..dol.len().saturating_sub(4)).step_by(4) {
        let Some(w) = word(dol, at).filter(|w| w & 0xFC1F_FFFF == 0x3C00_0000 | hi) else {
            continue;
        };
        let reg = w >> 21 & 31;
        let next = (1..=4).map(|i| at + i * 4).find(|&b| {
            word(dol, b).is_some_and(|x| x & 0xFC1F_FFFF == 0x3800_0000 | reg << 16 | lo)
        });
        if let Some(b) = next {
            found.push((at, b));
        }
    }
    match found[..] {
        [one] => Ok(one),
        _ => bail!(
            "the code that reserves the ARAM chunk's memory was not found in main.dol \
             ({} places load {size:#x})",
            found.len()
        ),
    }
}

/// Writes `size` into the two instructions [`find_size_code`] found.
pub fn put_size_code(dol: &mut [u8], (hi_at, lo_at): (usize, usize), size: u32) {
    let (hi, lo) = halves(size);
    for (at, half) in [(hi_at, hi), (lo_at, lo)] {
        if let Some(w) = word(dol, at) {
            put(dol, at, w & 0xFFFF_0000 | half);
        }
    }
}

/// The file offset of the record that describes the whole chunk, and the chunk's size.
fn find_chunk_record(dol: &[u8], base: u32) -> Result<(usize, u32)> {
    let mut found = Vec::new();
    for at in (0..dol.len().saturating_sub(15)).step_by(4) {
        if word(dol, at + 8) == Some(base) && word(dol, at) == Some(0) {
            let size = word(dol, at + 4).unwrap_or(0);
            if size != 0 && word(dol, at + 12) == Some(size) {
                found.push((at, size));
            }
        }
    }
    match found[..] {
        [one] => Ok(one),
        _ => bail!("the ARAM chunk's record was not found in main.dol"),
    }
}

/// The first place for `len` bytes among the files already after the chunk's end.
/// All of them count from that end.
pub fn free_place(taken: &[(u64, u64)], len: u64) -> Option<u64> {
    let mut taken = taken.to_vec();
    taken.sort_unstable();
    let mut at = 0u64;
    for (start, size) in taken {
        if at + len <= start {
            break;
        }
        at = at.max((start + size).div_ceil(ALIGN) * ALIGN);
    }
    (at + len.div_ceil(ALIGN) * ALIGN <= MAX_GROWTH).then_some(at)
}

pub fn no_room(len: u64) -> String {
    format!(
        "this file is in the ARAM chunk, which the game keeps in sound memory whole. It packs to \
         {} KB, and the files that outgrew their places can take {} KB together: make this one \
         smaller, or restore another",
        len.div_ceil(1024),
        MAX_GROWTH / 1024
    )
}

/// The journal's `_chunk`.
struct Grown {
    /// Where the chunk ended, and the files after it started.
    from: u64,
    /// Where those files are now.
    to: u64,
    len: u64,
    size: u32,
    record: usize,
    code: (usize, usize),
    refs: Vec<Ref>,
    /// The files' records are not all rewritten yet.
    moving: bool,
}

impl Grown {
    fn load(v: &Value) -> Result<Grown> {
        let n = |k: &str| {
            v.get(k)
                .and_then(Value::as_u64)
                .ok_or_else(|| anyhow!("the journal's {KEY} has no {k}"))
        };
        Ok(Grown {
            from: n("from")?,
            to: n("to")?,
            len: n("len")?,
            size: n("size")? as u32,
            record: n("record")? as usize,
            code: (n("lis")? as usize, n("addi")? as usize),
            refs: v
                .get("refs")
                .and_then(Value::as_array)
                .ok_or_else(|| anyhow!("the journal's {KEY} has no refs"))?
                .iter()
                .map(Ref::from_json)
                .collect::<Result<_>>()?,
            moving: v.get("moving").and_then(Value::as_bool).unwrap_or(false),
        })
    }

    fn json(&self) -> Value {
        json!({
            "from": self.from, "to": self.to, "len": self.len, "size": self.size,
            "record": self.record, "lis": self.code.0, "addi": self.code.1,
            "refs": self.refs.iter().map(Ref::to_json).collect::<Vec<Value>>(),
            "moving": self.moving,
        })
    }
}

/// Where a file at `offset` is when the files after the chunk have moved.
pub fn moved_offset(chunk: Option<&Value>, offset: u64) -> Option<u64> {
    let g = Grown::load(chunk?).ok()?;
    (g.from..g.from + g.len)
        .contains(&offset)
        .then(|| offset - g.from + g.to)
}

/// The other way round: where a file was before the chunk grew.
pub fn offset_before(chunk: Option<&Value>, offset: u64) -> Option<u64> {
    let g = Grown::load(chunk?).ok()?;
    (g.to..g.to + g.len)
        .contains(&offset)
        .then(|| offset - g.to + g.from)
}

/// The journal's record of a grown chunk, for [`moved_offset`].
pub fn journal_record(journal: &serde_json::Map<String, Value>) -> Option<&Value> {
    journal.get(KEY)
}

fn clones(journal: &serde_json::Map<String, Value>) -> bool {
    let c = journal.get("_clones").and_then(Value::as_object);
    c.is_some_and(|c| !c.is_empty())
}

/// Whether the grown chunk needs a REL's records changed.
pub fn uses_module(journal: &serde_json::Map<String, Value>, module: &str) -> bool {
    journal
        .get(KEY)
        .and_then(|v| Grown::load(v).ok())
        .is_some_and(|g| g.refs.iter().any(|r| r.module == module))
}

impl Editor {
    fn grown(&self) -> Result<Option<Grown>> {
        self.journal.get(KEY).map(Grown::load).transpose()
    }

    /// The files past the chunk's old end, as (offset from it, size), but for `except`.
    fn past_the_end(&self, from: u64, except: Option<&str>) -> Vec<(u64, u64)> {
        self.journal
            .iter()
            .filter(|(k, _)| !k.starts_with('_') && Some(k.as_str()) != except)
            .filter_map(|(_, v)| {
                let now = v.get("current")?;
                let at = now.get("offset")?.as_u64()?;
                let size = now.get("disc_size")?.as_u64()?;
                (from..from + MAX_GROWTH)
                    .contains(&at)
                    .then(|| (at - from, size))
            })
            .collect()
    }

    /// Where a file of the chunk that outgrew its place goes. Makes room after the
    /// chunk the first time.
    pub(crate) fn place_past_chunk(&mut self, key: &str, len: u64) -> Result<u64> {
        if len > MAX_GROWTH {
            return edit_error(no_room(len));
        }
        // a clone keeps records of its own, which can name a place in the longer part
        if clones(&self.journal) {
            return edit_error(
                "this file is in the ARAM chunk and doesn't fit its place. The chunk can't be made \
                 longer while a character slot is cloned: restore the cloned slots first",
            );
        }
        let from = match self.grown()? {
            Some(g) if !g.moving => g.from,
            _ => self.make_room()?,
        };
        match free_place(&self.past_the_end(from, Some(key)), len) {
            Some(at) if from + at + len <= self.layout.aram_chunk + MAX_CHUNK => Ok(from + at),
            _ => edit_error(no_room(len)),
        }
    }

    fn index_file(&self) -> PathBuf {
        index_path_for(self.game.version.as_ref())
    }

    /// Moves the files after the chunk to the end of the archive.
    fn make_room(&mut self) -> Result<u64> {
        let g = match self.grown()? {
            Some(g) => g, // cut short the last time
            None => {
                let base = u32::try_from(self.layout.aram_chunk)?;
                let dol = self.read_dol()?;
                let (record, size) = find_chunk_record(&dol, base)?;
                let code = find_size_code(&dol, size)?;
                let from = u64::from(base) + u64::from(size);
                let (len, refs) = after_chunk(&load_index(&self.index_file())?, from)?;
                let end = std::fs::metadata(&self.archive)?.len();
                let to = end.div_ceil(SECTOR) * SECTOR + from % SECTOR;
                let live = read_at(&self.archive, from, len as usize)?;
                write_at(&self.archive, to, &live)?;
                Grown {
                    from,
                    to,
                    len,
                    size,
                    record,
                    code,
                    refs,
                    moving: true,
                }
            }
        };
        self.journal.insert(KEY.into(), g.json());
        self.save()?;
        self.move_records(&g.refs, g.from, g.to, g.len)?;
        self.journal
            .insert(KEY.into(), Grown { moving: false, ..g }.json());
        self.save()?;
        self.grown()?
            .map(|g| g.from)
            .ok_or_else(|| anyhow!("the journal lost its {KEY}"))
    }

    /// Repoints the records in `refs` that name a place in `from..from+len` to the same
    /// place counted from `to`, and what the journal knows of those files.
    fn move_records(&mut self, refs: &[Ref], from: u64, to: u64, len: u64) -> Result<()> {
        let moved = |v: u64| (from..from + len).contains(&v).then(|| v - from + to);
        let mut writes = Vec::new();
        for r in refs {
            let mut rec = self.read_descriptor(r)?;
            if let Some(v) = word(&rec, 8).and_then(|v| moved(v.into())) {
                put(&mut rec, 8, u32::try_from(v)?);
                writes.push((r.clone(), rec));
            }
        }
        self.write_descriptors(&writes)?;
        let keys: Vec<String> = refs.iter().map(Ref::key).collect();
        for (_, v) in self.journal.iter_mut().filter(|(k, _)| !k.starts_with('_')) {
            for part in ["original", "current"] {
                let at = v[part].get("offset").and_then(Value::as_u64);
                // a file of the chunk that grew is there as well, and stays
                let own = v["refs"].as_array().is_some_and(|rs| {
                    rs.iter()
                        .filter_map(|r| Ref::from_json(r).ok())
                        .any(|r| keys.contains(&r.key()))
                });
                if let (true, Some(n)) = (own, at.and_then(moved)) {
                    v[part]["offset"] = json!(n);
                }
            }
            for key in &keys {
                let Some(old) = v["descriptors"].get(key).and_then(Value::as_str) else {
                    continue;
                };
                let mut rec = unhex(old)?;
                if let Some(n) = word(&rec, 8).and_then(|n| moved(n.into())) {
                    put(&mut rec, 8, u32::try_from(n)?);
                    v["descriptors"][key] = json!(hex(&rec));
                }
            }
        }
        self.save()
    }

    /// Makes the chunk as long as its files need, and puts the files after it back
    /// when none of its own is past its old end any more.
    pub(crate) fn settle_chunk(&mut self) -> Result<()> {
        let Some(g) = self.grown()? else {
            return Ok(());
        };
        let past = self.past_the_end(g.from, None);
        let grown = past
            .iter()
            .map(|(at, len)| (at + len).div_ceil(ALIGN) * ALIGN)
            .max()
            .unwrap_or(0);
        let size = g.size + grown as u32;
        let mut dol = self.read_dol()?;
        if word(&dol, g.record + 4) != Some(size) {
            put(&mut dol, g.record + 4, size);
            put(&mut dol, g.record + 12, size);
            put_size_code(&mut dol, g.code, size);
            std::fs::write(&self.dol, &dol)?;
        }
        if !past.is_empty() {
            return Ok(());
        }
        // what they hold now, which can be an edit made since
        let live = read_at(&self.archive, g.to, g.len as usize)?;
        write_at(&self.archive, g.from, &live)?;
        self.move_records(&g.refs, g.to, g.from, g.len)?;
        self.journal.shift_remove(KEY);
        for r in g.refs.iter().filter(|r| r.module != "dol") {
            self.maybe_unbackup_rel(&r.module)?;
        }
        self.save()
    }
}

/// The files after the chunk that have to make room: how far they reach from its end,
/// and every record that names one.
fn after_chunk(entries: &[Entry], from: u64) -> Result<(u64, Vec<Ref>)> {
    let mut files: Vec<&Entry> = entries
        .iter()
        .filter(|e| e.archive == "ZZZZ.dat" && e.offset >= from)
        .collect();
    files.sort_by_key(|e| e.offset);
    let mut end = from + MAX_GROWTH;
    let mut refs = Vec::new();
    for e in files {
        if e.offset >= end {
            break;
        }
        end = end.max((e.offset + e.disc_size).div_ceil(SECTOR) * SECTOR);
        let before = refs.len();
        for r in &e.refs {
            refs.extend(Ref::parse(r)?);
        }
        if refs.len() == before {
            return edit_error(format!(
                "this file can't grow: file {} after the ARAM chunk has no known record, so it \
                 can't make room",
                e.id
            ));
        }
    }
    Ok((end - from, refs))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(words: &[u32]) -> Vec<u8> {
        words.iter().flat_map(|w| w.to_be_bytes()).collect()
    }

    #[test]
    fn the_size_in_the_code_is_found_and_changed() {
        // lis r3,0x4D; stw r0,0x14(r1); addi r3,r3,0x6600
        let mut d = code(&[0x9421_FFF0, 0x3C60_004D, 0x9001_0014, 0x3863_6600]);
        let at = find_size_code(&d, 0x4D_6600).unwrap();
        assert_eq!(at, (4, 12));
        // a low half with its top bit set takes one more in the high half
        put_size_code(&mut d, at, 0x4F_9000);
        assert_eq!(
            d,
            code(&[0x9421_FFF0, 0x3C60_0050, 0x9001_0014, 0x3863_9000])
        );
        assert_eq!(find_size_code(&d, 0x4F_9000).unwrap(), at);
        assert!(find_size_code(&d, 0x4D_6600).is_err());
        // another register is another number, and two places are one too many
        assert!(find_size_code(&code(&[0x3C60_004D, 0x3884_6600]), 0x4D_6600).is_err());
        let twice = code(&[0x3C60_004D, 0x3863_6600, 0x3C80_004D, 0x3884_6600]);
        assert!(find_size_code(&twice, 0x4D_6600).is_err());
    }

    #[test]
    fn the_chunk_record_is_the_one_with_its_size_twice() {
        let mut d = code(&[1, 0, 0x40, 0x1A15_E800, 0x20]);
        d.extend(code(&[0, 0x4D_6600, 0x1A15_E800, 0x4D_6600]));
        assert_eq!(find_chunk_record(&d, 0x1A15_E800).unwrap(), (20, 0x4D_6600));
        assert!(find_chunk_record(&d, 0x1A15_E000).is_err());
    }

    #[test]
    fn grown_files_go_in_the_first_gap() {
        assert_eq!(free_place(&[], 100), Some(0));
        assert_eq!(free_place(&[(0, 100)], 10), Some(128));
        assert_eq!(free_place(&[(256, 10), (0, 100)], 128), Some(128));
        assert_eq!(free_place(&[(256, 10), (0, 100)], 129), Some(288));
        assert_eq!(
            free_place(&[(0, MAX_GROWTH - 32)], 32),
            Some(MAX_GROWTH - 32)
        );
        assert_eq!(free_place(&[(0, MAX_GROWTH - 32)], 33), None);
    }
}
