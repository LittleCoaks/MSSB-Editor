//! Port of zzzzdat/layout.py.
//!
//! Where each build of the game keeps its tables.
//!
//! Every version of Mario Superstar Baseball has the same data laid out in the
//! same order in main.dol -- the character sub-file table, the master character
//! descriptors, the stadium files, the MusyX groups, the streamed-music table --
//! but at different addresses, because the code around them is a different size
//! in each region. Rather than keep a hand-written address list per version, this
//! module *finds* the tables in whatever DOL it is given and reports where they
//! are. The US addresses are the defaults, so nothing changes for GYQE01 even if
//! the search is skipped.
//!
//! How each table is found (all of it from the DOL alone, so it works before
//! anything has been read out of ZZZZ.dat):
//!
//! * **RELs in aaaa.dat** -- three consecutive compressed descriptors, the first
//!   at archive offset 0x800, whose contents are menus.rel, game.rel, debug.rel.
//!   This is the table entries 0-2 of which `descriptors.py` documents at
//!   0x800E8AA8 in the US build.
//! * **The ARAM chunk and the sub-file table** -- one *stored* descriptor for a
//!   multi-megabyte block, immediately followed by the long run of per-slot
//!   sub-file descriptors. Its offset is the base the master table's own offsets
//!   are relative to (0x1A15E800 in the US build), and the run starts 16 bytes
//!   after it.
//! * **The master character table** -- the longest run of records that only make
//!   sense as offsets *inside* that chunk (32-byte aligned, not 0x800), starting
//!   at the record for offset zero, which is the chunk's first body model.
//! * **The stadium table** -- the run of ordinary descriptors that ends exactly
//!   where the master table begins; its length divided by three is the number of
//!   stadiums.
//! * **The MusyX groups** -- the run of descriptors before the stadium table,
//!   confirmed by decoding the first one and checking it is a group file.
//! * **The hand, hand-pose, slot, glove and event-set tables** -- derived from
//!   the sub-file table's address, and confirmed against the tables' contents,
//!   which are identical in every build; if the derivation disagrees, those
//!   contents are searched for instead. (The slot table works the other way
//!   round: finding it by content is what pins down how many entries the master
//!   table ends with.)
//! * **The streamed-music table** -- the run of 16-byte records whose first word
//!   points at an `snd/my_snd_h/...` path.
//!
//! [`use_layout`] points the modules that read these tables at one layout. There
//! is one game open at a time, so they hold it as module state rather than
//! threading it through every call; the Python `Store` sets it when it opens a
//! game, and the resolved addresses are cached in the index so the search runs
//! once per version.
//!
//! Deliberate differences from Python:
//!
//! * A slot table address that would be negative (a master table shorter than
//!   its shared entries) wraps instead of going negative. Only a corrupt DOL
//!   gets there, and [`check`] reports it.
//! * Reads past the end of the DOL end the search at that point instead of
//!   raising, so [`resolve`] returns the defaults for what it could not place.

use std::collections::BTreeMap;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{LazyLock, RwLock};

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::chars;
use crate::game::Archive;
use crate::index::{load_dol_sections, looks_like_descriptor, Section, FLAG_COMPRESSED};
use crate::lzss;
use crate::music::dolinfo;
use crate::musyx;
use crate::stadiums;
use crate::versions::US_KEY;

// The tables' shapes, which no version changes (54 slots of 19 animation tracks,
// six hand descriptors each, three file slots per stadium).
pub const SLOTS: usize = 54;
pub const TRACKS: usize = 19;
pub const HANDS_PER_SLOT: usize = 6;
pub const SLOTS_PER_STADIUM: usize = 3;
/// master table: bodies, texture sets, seven sub-items per slot, a rig per slot,
/// then the shared hand-pose event sets
pub const MASTER_SHARED_BASE: usize = 486;

/// aram.dat is about 1.5 MB; the RELs are the only things in it.
const AAAA_MAX: u64 = 4 << 20;
const FLAG: u64 = FLAG_COMPRESSED as u64;

/// One build's addresses. The defaults are the US build (GYQE01).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Layout {
    pub key: String,
    pub aram_chunk: u64,
    pub subfiles_va: u64,
    pub hand_table_va: u64,
    /// hand-pose event sets held outside ARAM
    pub event_copy_va: u64,
    pub slot_table_va: u64,
    pub glove_va: u64,
    pub event_set_va: u64,
    pub master_va: u64,
    pub master_entries: usize,
    pub stadium_va: u64,
    pub stadiums: usize,
    pub musyx_va: u64,
    pub musyx_count: usize,
    pub rel_table_va: u64,
    /// the RELs, then the screens the DOL itself loads
    pub rel_table_count: usize,
    /// module -> (archive offset, bytes on disc, decompressed size)
    pub rels: BTreeMap<String, (u64, u64, u64)>,
    pub music_table_va: u64,
    pub music_tracks: usize,
    /// False when these are the defaults, not a search result
    pub resolved: bool,
}

impl Default for Layout {
    fn default() -> Self {
        Layout::us()
    }
}

impl Layout {
    /// The US build's addresses (Python's `layout.US`).
    pub fn us() -> Layout {
        let mut rels = BTreeMap::new();
        rels.insert("menus".to_string(), (0x800, 0x5A818, 0x1027E4));
        rels.insert("game".to_string(), (0x5B800, 0xF4450, 0x2220F8));
        rels.insert("debug".to_string(), (0x150000, 0x271C0, 0x5912C));
        Layout {
            key: US_KEY.to_string(),
            aram_chunk: 0x1A15E800,
            subfiles_va: 0x800F1D78,
            hand_table_va: 0x800F5D98,
            event_copy_va: 0x800F71D8,
            slot_table_va: 0x800F73B8,
            glove_va: 0x800EEAAC,
            event_set_va: 0x800EEB18,
            master_va: 0x800EFD38,
            master_entries: 516,
            stadium_va: 0x800EFBE8,
            stadiums: 7,
            musyx_va: 0x800EF508,
            musyx_count: 48,
            rel_table_va: 0x800E8AA8,
            rel_table_count: 68,
            rels,
            music_table_va: 0x800E87B4,
            music_tracks: 15,
            resolved: false,
        }
    }

    /// {(offset, disc size): file name} for the RELs, which live in aaaa.dat.
    pub fn aaaa_entries(&self) -> BTreeMap<(u64, u64), String> {
        self.rels
            .iter()
            .map(|(m, &(o, c, _))| ((o, c), format!("{m}.rel")))
            .collect()
    }

    /// (table address, entry count, base offset) for tables whose offsets are
    /// relative to a chunk of the archive rather than to its start.
    pub fn relative_tables(&self) -> Vec<(u64, u64, u64)> {
        vec![(self.master_va, self.master_entries as u64, self.aram_chunk)]
    }
}

// ------------------------------------------------------------------- DOL --

fn be32(b: &[u8]) -> u64 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as u64
}

/// A DOL's data sections, addressable both ways.
struct Dol<'a> {
    data: &'a [u8],
    sections: Vec<Section>,
}

impl<'a> Dol<'a> {
    fn new(data: &'a [u8]) -> Result<Self> {
        Ok(Dol {
            data,
            sections: load_dol_sections(data)?,
        })
    }

    /// (file offset, length, address) of the sections descriptors can be in.
    fn data_sections(&self) -> Vec<(usize, usize, u64)> {
        self.sections
            .iter()
            .filter(|s| s.name == ".data")
            .map(|s| (s.offset, s.len, s.base))
            .collect()
    }

    fn offset_of(&self, va: u64) -> Option<usize> {
        self.sections
            .iter()
            .find(|s| va >= s.base && va - s.base < s.len as u64)
            .map(|s| s.offset + (va - s.base) as usize)
    }

    fn va_of(&self, off: usize) -> Option<u64> {
        self.sections
            .iter()
            .find(|s| off >= s.offset && off - s.offset < s.len)
            .map(|s| s.base + (off - s.offset) as u64)
    }

    /// Four big-endian words at file offset `off`.
    fn rec_at(&self, off: usize) -> Option<[u64; 4]> {
        let b = self.data.get(off..off.checked_add(16)?)?;
        Some(std::array::from_fn(|k| be32(&b[k * 4..])))
    }

    /// The record at address `va`: (p, fs, off, cs).
    fn record(&self, va: u64) -> Option<[u64; 4]> {
        self.rec_at(self.offset_of(va)?)
    }

    /// The NUL-terminated string at `va`, searched for within `limit` bytes.
    fn cstr(&self, va: u64, limit: usize) -> Option<String> {
        let o = self.offset_of(va)?;
        let end = o.saturating_add(limit).min(self.data.len());
        let rel = self.data.get(o..end)?.iter().position(|&b| b == 0)?;
        Some(String::from_utf8_lossy(&self.data[o..o + rel]).into_owned())
    }

    /// Addresses at which these exact bytes appear in a data section.
    fn find(&self, pattern: &[u8]) -> Vec<u64> {
        let mut out = Vec::new();
        if pattern.is_empty() || pattern.len() > self.data.len() {
            return out;
        }
        for i in 0..=self.data.len() - pattern.len() {
            if &self.data[i..i + pattern.len()] == pattern {
                if let Some(va) = self.va_of(i) {
                    out.push(va);
                }
            }
        }
        out
    }
}

/// [(address, record count)] of every run of back-to-back descriptors.
/// With `base` set, the records are read as offsets inside that chunk.
fn runs(dol: &Dol, archive_size: u64, base: u64, align: u64, minimum: usize) -> Vec<(u64, usize)> {
    let limit = archive_size.saturating_sub(base);
    let mut out = Vec::new();
    for (fo, ln, addr) in dol.data_sections() {
        let end = fo as i64 + ln as i64 - 16;
        let mut i = fo as i64;
        let mut start: Option<u64> = None;
        let mut count = 0usize;
        while i <= end {
            let at = i as usize;
            match dol.rec_at(at) {
                Some([p, fs, off, cs]) if looks_like_descriptor(p, fs, off, cs, limit, align) => {
                    if start.is_none() {
                        start = Some(addr + (at - fo) as u64);
                    }
                    count += 1;
                    i += 16;
                }
                _ => {
                    if let Some(s) = start {
                        if count >= minimum {
                            out.push((s, count));
                        }
                    }
                    start = None;
                    count = 0;
                    i += 4;
                }
            }
        }
        if let Some(s) = start {
            if count >= minimum {
                out.push((s, count));
            }
        }
    }
    out
}

// ------------------------------------------------------------- searching --

type RelTable = BTreeMap<String, (u64, u64, u64)>;

/// The address of `relFileTable` in a main.dol. It differs between versions.
pub fn rel_table_va(dol: &[u8]) -> Option<u32> {
    let (va, _) = find_rel_table(&Dol::new(dol).ok()?)?;
    u32::try_from(va).ok()
}

/// The three RELs' descriptors: compressed, ascending, the first at 0x800.
fn find_rel_table(dol: &Dol) -> Option<(u64, RelTable)> {
    for (fo, ln, addr) in dol.data_sections() {
        if ln < 48 {
            continue;
        }
        for i in (fo..fo + ln - 48).step_by(4) {
            let Some(recs) = (0..3)
                .map(|k| dol.rec_at(i + k * 16))
                .collect::<Option<Vec<_>>>()
            else {
                continue;
            };
            if recs[0][2] != 0x800 {
                continue;
            }
            if recs.iter().any(|r| {
                r[1] >> 28 != FLAG || r[3] == 0 || r[2] & 0x7FF != 0 || r[2] + r[3] > AAAA_MAX
            }) {
                continue;
            }
            if !(recs[0][2] < recs[1][2] && recs[1][2] < recs[2][2]) {
                continue;
            }
            if (0..2).any(|k| recs[k][2] + recs[k][3] > recs[k + 1][2]) {
                continue;
            }
            let rels: RelTable = ["menus", "game", "debug"]
                .iter()
                .zip(recs.iter())
                .map(|(m, r)| (m.to_string(), (r[2], r[3], r[1] & 0x0FFF_FFFF)))
                .collect();
            return Some((addr + (i - fo) as u64, rels));
        }
    }
    None
}

/// (ARAM chunk offset, sub-file table address): a stored descriptor for a
/// multi-megabyte block with the sub-file table right behind it.
fn find_chunk(dol: &Dol, archive_size: u64) -> Option<(u64, u64)> {
    let mut best: Option<(u64, u64, u64)> = None; // (offset, table address, size)
    for (fo, ln, addr) in dol.data_sections() {
        let mut i = fo;
        while i + 16 < fo + ln {
            if let Some([p, fs, off, cs]) = dol.rec_at(i) {
                let skip = p != 0
                    || fs >> 28 != 0
                    || cs != (fs & 0x0FFF_FFFF)
                    || cs < (1 << 20)
                    || off & 0x7FF != 0
                    || off + cs > archive_size;
                if !skip {
                    let mut following = 0;
                    let mut j = i + 16;
                    while j + 16 <= fo + ln && following < 4 {
                        let Some([q, qfs, qoff, qcs]) = dol.rec_at(j) else {
                            break;
                        };
                        if !looks_like_descriptor(q, qfs, qoff, qcs, archive_size, 0x7FF) {
                            break;
                        }
                        following += 1;
                        j += 16;
                    }
                    if following >= 4 && best.is_none_or(|b| cs > b.2) {
                        best = Some((off, addr + (i - fo) as u64 + 16, cs));
                    }
                }
            }
            i += 4;
        }
    }
    best.map(|b| (b.0, b.1))
}

/// The master character table: a long run of chunk-relative descriptors
/// whose first record is the one at offset zero inside the chunk -- entry 0 is
/// the first body model, which is what the chunk starts with. Ordinary
/// descriptors with small offsets also read as chunk-relative, so that first
/// record is what tells the real table from them.
fn find_master(dol: &Dol, archive_size: u64, chunk: u64) -> Option<(u64, usize)> {
    let mut best: Option<(u64, usize)> = None;
    for (start, count) in runs(dol, archive_size, chunk, 0x1F, 100) {
        // the stadium table sits directly in front of the master one and its
        // offsets read as chunk-relative too, so the run can begin early
        for i in 0..count {
            let va = start + i as u64 * 16;
            if let Some(rec) = dol.record(va) {
                if rec[2] == 0 && rec[1] >> 28 == FLAG && rec[3] != 0 {
                    let left = count - i;
                    if left >= 100 && best.is_none_or(|b| left > b.1) {
                        best = Some((va, left));
                    }
                    break;
                }
            }
        }
    }
    best
}

/// The descriptor run that ends where the master table starts.
fn find_stadiums(runs: &[(u64, usize)], master_va: u64) -> Option<(u64, usize)> {
    for &(va, count) in runs {
        if va < master_va
            && master_va <= va + count as u64 * 16
            && (master_va - va).is_multiple_of(16)
        {
            let slots = (master_va - va) / 16;
            if slots >= SLOTS_PER_STADIUM as u64 && slots.is_multiple_of(SLOTS_PER_STADIUM as u64) {
                return Some((va, (slots / SLOTS_PER_STADIUM as u64) as usize));
            }
        }
    }
    None
}

/// The descriptor run before the stadium table, confirmed by decoding its
/// first file and finding a MusyX group header.
fn find_musyx(
    dol: &Dol,
    runs: &[(u64, usize)],
    stadium_va: u64,
    archive: Option<&Archive>,
) -> Option<(u64, usize)> {
    let mut cands: Vec<(u64, usize)> = runs.iter().copied().filter(|r| r.0 < stadium_va).collect();
    cands.sort_by_key(|r| std::cmp::Reverse(r.0));
    for (va, count) in cands {
        let Some(archive) = archive else {
            return Some((va, count));
        };
        let Some([p, fs, off, cs]) = dol.record(va) else {
            continue;
        };
        let size = fs & 0x0FFF_FFFF;
        if size > (8 << 20) {
            continue;
        }
        let Ok(mut head) = archive.read(off, cs) else {
            continue;
        };
        if fs >> 28 == FLAG {
            match lzss::decompress(
                &head,
                (p & 0xFF) as u32,
                ((p >> 8) & 0xFF) as u32,
                size as usize,
            ) {
                Ok(d) => head = d,
                Err(_) => continue,
            }
        }
        if musyx::is_group(&head).unwrap_or(false) {
            return Some((va, count));
        }
    }
    None
}

/// (table address, track count) of the streamed-music table: 16-byte records
/// starting with a pointer to an snd/my_snd_h path.
fn find_music(dol: &Dol) -> Option<(u64, usize)> {
    let mut hits: Vec<(u64, u64)> = Vec::new();
    for (fo, ln, addr) in dol.data_sections() {
        let mut i = fo;
        while i + 16 < fo + ln {
            if let Some(b) = dol.data.get(i..i + 4) {
                let ptr = be32(b);
                if ptr > 0x8000_0000 && ptr < 0x8040_0000 {
                    if let Some(s) = dol.cstr(ptr, 48) {
                        if s.starts_with("snd/my_snd_h/") {
                            hits.push((addr + (i - fo) as u64, ptr));
                        }
                    }
                }
            }
            i += 4;
        }
    }
    let first = hits.first()?.0;
    let run = hits
        .iter()
        .enumerate()
        .filter(|(n, h)| h.0 == first + *n as u64 * 16)
        .count();
    Some((first, run))
}

fn u16_table(values: &[u16]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_be_bytes()).collect()
}

/// Confirm (or, if the derivation is wrong, locate) the small tables whose
/// contents are the same in every build.
fn find_named_tables(dol: &Dol, l: &mut Layout) {
    let glove: Vec<u16> = (0..SLOTS).map(|s| (s * HANDS_PER_SLOT) as u16).collect();
    let event_sets: Vec<u16> = chars::EVENT_SETS.iter().map(|&v| v as u16).collect();
    let slot_pattern = u16_table(&chars::SLOT_TABLE);
    let checks: [(&str, Vec<u8>, Option<u64>); 3] = [
        ("slot_table_va", slot_pattern, Some(l.slot_table_va)),
        ("glove_va", u16_table(&glove), None),
        ("event_set_va", u16_table(&event_sets), None),
    ];
    for (name, pattern, derived) in checks {
        let hits = dol.find(&pattern);
        if let Some(d) = derived {
            if hits.contains(&d) {
                continue;
            }
        }
        if hits.len() == 1 {
            match name {
                "slot_table_va" => l.slot_table_va = hits[0],
                "glove_va" => l.glove_va = hits[0],
                _ => l.event_set_va = hits[0],
            }
        }
    }
}

// --------------------------------------------------------------- resolve --

/// Find one build's tables in its main.dol. Anything the search cannot
/// place keeps the US address, so a partly recognised DOL still works as far
/// as it goes. `key` is empty for the US build's default key.
pub fn resolve(
    dol_data: &[u8],
    archive_size: u64,
    archive: Option<&Archive>,
    key: &str,
) -> Result<Layout> {
    let dol = Dol::new(dol_data)?;
    let mut l = Layout::us();
    l.key = if key.is_empty() {
        US_KEY.to_string()
    } else {
        key.to_string()
    };
    if let Some((va, rels)) = find_rel_table(&dol) {
        l.rel_table_va = va;
        l.rels = rels;
    }
    if let Some((chunk, subfiles)) = find_chunk(&dol, archive_size) {
        l.aram_chunk = chunk;
        l.subfiles_va = subfiles;
        l.hand_table_va = subfiles + (SLOTS * TRACKS * 16) as u64;
        l.event_copy_va = l.hand_table_va + (SLOTS * HANDS_PER_SLOT * 16) as u64;
        if let Some((master, entries)) = find_master(&dol, archive_size, l.aram_chunk) {
            l.master_va = master;
            l.master_entries = entries;
            l.slot_table_va = l
                .event_copy_va
                .wrapping_add_signed((entries as i64 - MASTER_SHARED_BASE as i64) * 16);
            let all = runs(&dol, archive_size, 0, 0x7FF, 3);
            if let Some(&(_, n)) = all.iter().find(|r| r.0 == l.rel_table_va) {
                l.rel_table_count = n;
            }
            if let Some((va, n)) = find_stadiums(&all, l.master_va) {
                l.stadium_va = va;
                l.stadiums = n;
                if let Some((mva, mn)) = find_musyx(&dol, &all, l.stadium_va, archive) {
                    l.musyx_va = mva;
                    l.musyx_count = mn;
                }
            }
        }
    }
    find_named_tables(&dol, &mut l);
    // the slot table's contents pin down where it is, and so how many shared
    // entries the master table ends with -- a surer count than the run's length,
    // which stops one short when the last record does not read as a descriptor
    let shared = (l.slot_table_va as i64 - l.event_copy_va as i64).div_euclid(16);
    if 0 < shared && shared <= 64 && l.slot_table_va > l.event_copy_va {
        l.master_entries = MASTER_SHARED_BASE + shared as usize;
    }
    if let Some((va, n)) = find_music(&dol) {
        l.music_table_va = va;
        l.music_tracks = n;
    }
    l.resolved = true;
    Ok(l)
}

/// What about a resolved layout does not add up. Empty means it all does.
pub fn check(l: &Layout) -> Vec<String> {
    let mut bad = Vec::new();
    let expect_slot =
        l.event_copy_va as i64 + (l.master_entries as i64 - MASTER_SHARED_BASE as i64) * 16;
    if l.slot_table_va as i64 != expect_slot {
        bad.push(
            "the slot table is not where the character tables' sizes say it should be".to_string(),
        );
    }
    if l.hand_table_va != l.subfiles_va + (SLOTS * TRACKS * 16) as u64 {
        bad.push("the hand table is not right after the sub-file table".to_string());
    }
    if l.master_entries < MASTER_SHARED_BASE {
        bad.push(format!(
            "the master table has only {} entries",
            l.master_entries
        ));
    }
    if !(1..=32).contains(&l.stadiums) {
        bad.push(format!("{} stadiums", l.stadiums));
    }
    if l.rels.len() != 3 {
        bad.push("the RELs' descriptors were not found in the DOL".to_string());
    }
    bad
}

// ------------------------------------------------------------------- use --

static CURRENT: LazyLock<RwLock<Layout>> = LazyLock::new(|| RwLock::new(Layout::us()));

/// The layout in use (the US one until [`use_layout`] is called).
pub fn current() -> Layout {
    match CURRENT.read() {
        Ok(g) => g.clone(),
        Err(p) => p.into_inner().clone(),
    }
}

/// Point every module that reads a DOL table at this build's addresses.
/// One game is open at a time, so the addresses live as module state; this is
/// the only place that writes them.
pub fn use_layout(l: &Layout) {
    chars::set_addresses(
        l.aram_chunk,
        l.subfiles_va,
        l.hand_table_va,
        l.event_copy_va,
        l.slot_table_va,
        l.glove_va,
        l.event_set_va,
        l.master_va,
        l.master_entries,
    );
    stadiums::STADIUM_VA.store(l.stadium_va, Relaxed);
    dolinfo::TABLE_VA.store(l.music_table_va, Relaxed);
    match CURRENT.write() {
        Ok(mut g) => *g = l.clone(),
        Err(p) => *p.into_inner() = l.clone(),
    }
}

/// Serializes the tests that read or move the table addresses (module state).
#[cfg(test)]
pub(crate) fn test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    match LOCK.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chars;
    use std::collections::BTreeMap;

    const ARCHIVE: u64 = 0x2000000;
    const CHUNK: u64 = 0x1000000;
    const BASE: u64 = 0x80100000; // where the synthetic .data section lives
    const TEXT_BASE: u64 = 0x80003100;

    fn descriptor(size: u64, off: u64, cs: u64, lb: u64, rb: u64) -> Vec<u8> {
        let p = ((rb << 8) | lb) as u32;
        let words = [p, ((4u32 << 28) | size as u32), off as u32, cs as u32];
        words.iter().flat_map(|w| w.to_be_bytes()).collect()
    }

    fn descr(size: u64, off: u64, cs: u64) -> Vec<u8> {
        descriptor(size, off, cs, 0xB, 4)
    }

    fn stored(size: u64, off: u64) -> Vec<u8> {
        [0u32, size as u32, off as u32, size as u32]
            .iter()
            .flat_map(|w| w.to_be_bytes())
            .collect()
    }

    /// A DOL holding one of every table this program looks for, and the
    /// addresses it should find them at. The tables are laid out the way every
    /// version lays them out, at addresses no real build uses.
    fn build_dol() -> (Vec<u8>, BTreeMap<&'static str, u64>) {
        let mut data: Vec<u8> = Vec::new();
        let mut at: BTreeMap<&'static str, u64> = BTreeMap::new();
        fn align(data: &mut Vec<u8>) {
            while !data.len().is_multiple_of(16) {
                data.push(0);
            }
        }
        fn put(
            data: &mut Vec<u8>,
            at: &mut BTreeMap<&'static str, u64>,
            name: &'static str,
            blob: &[u8],
        ) {
            align(data);
            at.insert(name, BASE + data.len() as u64);
            data.extend_from_slice(blob);
        }
        fn gap(data: &mut Vec<u8>, n: usize) {
            data.extend(std::iter::repeat_n(0u8, n));
            align(data);
        }

        // the three RELs in aaaa.dat, then the streamed-music table
        let rels: Vec<u8> = [
            descr(0x100000, 0x800, 0x50000),
            descr(0x200000, 0x51000, 0x90000),
            descr(0x50000, 0xE1000, 0x20000),
        ]
        .concat();
        put(&mut data, &mut at, "rels", &rels);
        gap(&mut data, 64);
        let strings_at = BASE + data.len() as u64 + 15 * 16 + 64;
        let names: [&[u8]; 2] = [
            b"snd/my_snd_h/mario_01_h.adp\0",
            b"snd/my_snd_h/koopa_h.adp\0",
        ];
        let music: Vec<u8> = (0..15u64)
            .flat_map(|i| {
                let ptr = strings_at + if i < 8 { 0 } else { names[0].len() as u64 };
                [
                    ptr as u32,
                    (0x1000 * (i + 1)) as u32,
                    0,
                    (0x1000 * (i + 1)) as u32,
                ]
            })
            .flat_map(|w| w.to_be_bytes())
            .collect();
        put(&mut data, &mut at, "music", &music);
        gap(&mut data, 64);
        assert_eq!(BASE + data.len() as u64, strings_at);
        data.extend_from_slice(&names.concat());
        gap(&mut data, 64);

        // the small tables, recognised by their contents
        let glove: Vec<u8> = (0..chars::SLOTS)
            .flat_map(|s| ((s * 6) as u16).to_be_bytes())
            .collect();
        put(&mut data, &mut at, "glove", &glove);
        let event_sets: Vec<u8> = chars::EVENT_SETS
            .iter()
            .flat_map(|&v| (v as u16).to_be_bytes())
            .collect();
        put(&mut data, &mut at, "event_sets", &event_sets);
        gap(&mut data, 64);
        let musyx: Vec<u8> = (0..48u64)
            .flat_map(|i| descr(0x8000, 0x400000 + i * 0x1000, 0x4000))
            .collect();
        put(&mut data, &mut at, "musyx", &musyx);
        gap(&mut data, 64);

        // the stadium table runs straight into the master table, whose offsets
        // are inside the ARAM chunk (so 32-byte aligned, and small)
        let stadiums: Vec<u8> = (0..21u64)
            .flat_map(|i| descr(0x40000, 0x1800000 + i * 0x1000, 0x20000))
            .collect();
        put(&mut data, &mut at, "stadiums", &stadiums);
        let master: Vec<u8> = (0..516u64)
            .flat_map(|i| descr(0x8000, i * 0x20, 0x1000))
            .collect();
        put(&mut data, &mut at, "master", &master);
        gap(&mut data, 64);

        // the chunk itself, then the character tables behind it
        put(&mut data, &mut at, "chunk", &stored(0x400000, CHUNK));
        at.insert("subfiles", BASE + data.len() as u64);
        let n = chars::SLOTS * chars::TRACKS + chars::SLOTS * 6 + (516 - 486);
        let subfiles: Vec<u8> = (0..n as u64)
            .flat_map(|i| descr(0x4000, 0x100000 + i * 0x800, 0x2000))
            .collect();
        data.extend_from_slice(&subfiles);
        let slot: Vec<u8> = chars::SLOT_TABLE
            .iter()
            .flat_map(|v| v.to_be_bytes())
            .collect();
        put(&mut data, &mut at, "slot_table", &slot);
        gap(&mut data, 64);

        // A DOL header numbers seven text sections then eleven data ones, and the
        // first two data sections are always the exception tables -- descriptors
        // are only looked for in the ones after those.
        let text = vec![0u8; 0x40];
        let mut body = text.clone();
        body.extend(vec![0u8; 0x20]);
        body.extend(vec![0u8; 0x20]);
        body.extend_from_slice(&data);
        // (section index, file offset, size, address)
        let parts = [
            (0usize, 0x100u64, text.len() as u64, TEXT_BASE),
            (7, 0x100 + 0x40, 0x20, 0x80005600),
            (8, 0x100 + 0x60, 0x20, 0x80006C00),
            (9, 0x100 + 0x80, data.len() as u64, BASE),
        ];
        let mut offs = [0u32; 18];
        let mut addrs = [0u32; 18];
        let mut sizes = [0u32; 18];
        for (i, off, size, addr) in parts {
            offs[i] = off as u32;
            addrs[i] = addr as u32;
            sizes[i] = size as u32;
        }
        let mut dol = vec![0u8; 0x100 + body.len()];
        for (k, table) in [offs, addrs, sizes].iter().enumerate() {
            for (j, v) in table.iter().enumerate() {
                let at_head = k * 0x48 + j * 4;
                dol[at_head..at_head + 4].copy_from_slice(&v.to_be_bytes());
            }
        }
        dol[0x100..].copy_from_slice(&body);
        (dol, at)
    }

    #[test]
    fn resolve_finds_every_table() {
        let (dol, at) = build_dol();
        let l = resolve(&dol, ARCHIVE, None, "TEST").unwrap();
        assert!(check(&l).is_empty());
        assert!(l.resolved);
        assert_eq!(l.key, "TEST");
        assert_eq!(l.aram_chunk, CHUNK);
        assert_eq!(l.rel_table_va, at["rels"]);
        assert_eq!(rel_table_va(&dol).map(u64::from), Some(at["rels"]));
        let rels: BTreeMap<&str, (u64, u64, u64)> =
            l.rels.iter().map(|(k, v)| (k.as_str(), *v)).collect();
        assert_eq!(
            rels,
            BTreeMap::from([
                ("menus", (0x800, 0x50000, 0x100000)),
                ("game", (0x51000, 0x90000, 0x200000)),
                ("debug", (0xE1000, 0x20000, 0x50000)),
            ])
        );
        assert_eq!((l.musyx_va, l.musyx_count), (at["musyx"], 48));
        assert_eq!((l.stadium_va, l.stadiums), (at["stadiums"], 7));
        assert_eq!((l.master_va, l.master_entries), (at["master"], 516));
        assert_eq!(l.subfiles_va, at["subfiles"]);
        assert_eq!(
            l.hand_table_va,
            at["subfiles"] + (chars::SLOTS * chars::TRACKS * 16) as u64
        );
        assert_eq!(l.slot_table_va, at["slot_table"]);
        assert_eq!(l.glove_va, at["glove"]);
        assert_eq!(l.event_set_va, at["event_sets"]);
        assert_eq!((l.music_table_va, l.music_tracks), (at["music"], 15));
    }

    #[test]
    fn resolve_keeps_the_us_addresses_for_what_it_cannot_find() {
        let l = resolve(&[0u8; 0x200], ARCHIVE, None, "TEST").unwrap();
        assert_eq!(l.subfiles_va, Layout::us().subfiles_va);
        assert_eq!(l.aram_chunk, Layout::us().aram_chunk);
        assert!(l.resolved);
    }

    #[test]
    fn layout_survives_a_round_trip_through_json() {
        let (dol, _) = build_dol();
        let l = resolve(&dol, ARCHIVE, None, "TEST").unwrap();
        let back: Layout = serde_json::from_value(serde_json::to_value(&l).unwrap()).unwrap();
        assert_eq!(back, l);
    }

    #[test]
    fn from_json_ignores_fields_it_does_not_know() {
        let mut d = serde_json::to_value(Layout::us()).unwrap();
        d["something_added_later"] = serde_json::json!(1);
        let back: Layout = serde_json::from_value(d).unwrap();
        assert_eq!(back, Layout::us());
    }

    #[test]
    fn use_points_the_readers_at_the_layout() {
        let _g = test_lock();
        let (dol, at) = build_dol();
        let l = resolve(&dol, ARCHIVE, None, "TEST").unwrap();
        use_layout(&l);
        assert_eq!(chars::subfiles_va(), at["subfiles"]);
        assert_eq!(chars::master_va(), at["master"]);
        assert_eq!(chars::aram_chunk(), CHUNK);
        assert_eq!(crate::stadiums::STADIUM_VA.load(Relaxed), at["stadiums"]);
        assert_eq!(dolinfo::TABLE_VA.load(Relaxed), at["music"]);
        // and the character tables still classify by the new addresses
        let c = chars::classify(at["subfiles"] + (27 * chars::TRACKS) as u64 * 16).unwrap();
        assert_eq!((c.character, c.track), (Some("Hammer Bro"), Some(0)));
        use_layout(&Layout::us());
        assert_eq!(current(), Layout::us());
    }

    #[test]
    fn us_defaults_are_self_consistent() {
        let l = Layout::us();
        assert!(check(&l).is_empty());
        assert_eq!(
            l.aaaa_entries().get(&(0x800, 0x5A818)).map(String::as_str),
            Some("menus.rel")
        );
        assert_eq!(l.relative_tables(), vec![(0x800EFD38, 516, 0x1A15E800)]);
    }

    #[test]
    fn check_reports_a_bad_slot_table() {
        let mut l = Layout::us();
        l.slot_table_va += 16;
        assert_eq!(check(&l).len(), 1);
    }

    #[test]
    fn resolve_rejects_a_short_dol() {
        assert!(resolve(&[0u8; 16], 0x1000, None, "").is_err());
    }
}
