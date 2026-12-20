//! Port of zzzzdat/music/dolinfo.py.
//!
//! Reads the music stream table out of the game's DOL.
//!
//! Mario Superstar Baseball does not take a streamed track's length from the disc
//! filesystem. It keeps a table of 16-byte records in the DOL:
//!
//! ```text
//! struct { const char *path; u32 size; u32 loop_start; u32 loop_end; }
//! ```
//!
//! with one record per streamed music track. In an unmodified GYQE01 DOL the
//! table sits at 0x800E87B4 and every `size` field matches the corresponding .adp
//! file byte for byte. Every other version keeps it somewhere else, so when that
//! address does not hold the table `find_table` looks for it (`layout.py` also
//! points TABLE_VA at the right place once a game is open).
//!
//! That matters when replacing a track: the streamer uses `size` from here, not the
//! real file size. Drop in a shorter file and the console keeps reading past the
//! end of it; drop in a longer one and the tail is never played. This module
//! exposes the table so the installer can pad short files and hand the user the
//! patch needed for a different length.
//!
//! Note that star_01_h.adp and star_03_h.adp are not in this table -- they are
//! referenced from code outside the DOL, so their lengths are not checked here.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Serialize, Serializer};

use super::tracks::normpath;

const ENTRY_SIZE: u64 = 16;
const MAX_ENTRIES: u64 = 15;
const TRACK_PREFIX: &str = "snd/my_snd_h/";

/// Where the table starts in this build. layout.py sets it once a game is open
/// (`dolinfo.TABLE_VA = ...` in the Python); the port keeps it as module state
/// too, so the default is the US build's address.
pub static TABLE_VA: AtomicU64 = AtomicU64::new(0x800E_87B4);

// Relative to the folder holding snd/my_snd_h. GameCube Rebuilder keeps the DOL
// inside that folder; Dolphin's "Extract Files" puts it in a sys/ folder that is
// a *sibling* of files/, so the parent has to be searched too.
const DOL_LOCATIONS: &[&str] = &[
    "&&systemdata/Start.dol",
    "sys/main.dol",
    "sys/Start.dol",
    "Start.dol",
    "main.dol",
    "../sys/main.dol",
    "../sys/Start.dol",
    "../&&systemdata/Start.dol",
    "../main.dol",
    "../Start.dol",
];

/// One section of the DOL header: where its bytes sit in the file, and where it loads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Section {
    pub offset: u64,
    pub addr: u64,
    pub size: u64,
}

/// Minimal DOL reader: virtual address -> file offset.
#[derive(Debug, Clone)]
pub struct Dol<'a> {
    pub data: &'a [u8],
    /// The sections with a nonzero size, in header order.
    pub sections: Vec<Section>,
}

fn be_u32(data: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]])
}

impl<'a> Dol<'a> {
    /// None when the header is cut short (Python's `struct.unpack` would raise).
    pub fn new(data: &'a [u8]) -> Option<Dol<'a>> {
        if data.len() < 0xD8 {
            return None;
        }
        let mut sections = Vec::new();
        for i in 0..18 {
            let offset = u64::from(be_u32(data, i * 4));
            let addr = u64::from(be_u32(data, 0x48 + i * 4));
            let size = u64::from(be_u32(data, 0x90 + i * 4));
            if size != 0 {
                sections.push(Section { offset, addr, size });
            }
        }
        Some(Dol { data, sections })
    }

    /// File offset of a virtual address, or None when no section holds it.
    pub fn offset_of(&self, va: u64) -> Option<u64> {
        for s in &self.sections {
            if s.addr <= va && va < s.addr + s.size {
                return Some(s.offset + (va - s.addr));
            }
        }
        None
    }

    pub fn read_u32(&self, va: u64) -> Option<u32> {
        let o = self.offset_of(va)?;
        if o + 4 > self.data.len() as u64 {
            return None;
        }
        Some(be_u32(self.data, o as usize))
    }

    /// The NUL-terminated string at `va`, if the NUL comes within `limit` bytes.
    /// Non-ASCII bytes come out as U+FFFD, one per byte, as Python's
    /// `decode('ascii', 'replace')` does.
    pub fn read_cstr(&self, va: u64, limit: usize) -> Option<String> {
        let o = self.offset_of(va)?;
        let len = self.data.len() as u64;
        if o >= len {
            return None;
        }
        let stop = (o + limit as u64).min(len);
        let window = &self.data[o as usize..stop as usize];
        let end = window.iter().position(|&b| b == 0)?;
        Some(
            window[..end]
                .iter()
                .map(|&b| if b < 0x80 { b as char } else { '\u{FFFD}' })
                .collect(),
        )
    }
}

/// The first DOL_LOCATIONS entry under `root` that is a file, normalized.
pub fn find_dol(root: &Path) -> Option<PathBuf> {
    for rel in DOL_LOCATIONS {
        let p = normpath(&root.join(rel));
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

/// The address of the streamed-music table, or None. Used when TABLE_VA is
/// not this build's address. A single word pointing at a track path proves
/// nothing -- code holds those too -- so this looks for the longest run of
/// 16-byte records that all do.
pub fn find_table(dol: &Dol) -> Option<u64> {
    let len = dol.data.len() as u64;
    let mut hits: Vec<u64> = Vec::new();
    for s in &dol.sections {
        let end = (s.offset + s.size).min(len) as i64 - ENTRY_SIZE as i64;
        let mut i = s.offset as i64;
        while i < end {
            let at = i as usize;
            let ptr = be_u32(dol.data, at);
            if 0x8000_0000 < ptr && ptr < 0x8040_0000 {
                if let Some(text) = dol.read_cstr(u64::from(ptr), 48) {
                    if text.starts_with(TRACK_PREFIX) {
                        hits.push(s.addr + (at as u64 - s.offset));
                    }
                }
            }
            i += 4;
        }
    }
    let seen: HashSet<u64> = hits.iter().copied().collect();
    let mut best: Option<u64> = None;
    let mut best_len = 0u64;
    for &va in &hits {
        if va >= ENTRY_SIZE && seen.contains(&(va - ENTRY_SIZE)) {
            continue; // not the start of its run
        }
        let mut n = 1u64;
        while seen.contains(&(va + n * ENTRY_SIZE)) {
            n += 1;
        }
        if n > best_len {
            best = Some(va);
            best_len = n;
        }
    }
    if best_len >= 2 {
        best
    } else {
        None
    }
}

/// One streamed track's record in the DOL table.
///
/// The size fields are None where the table runs past the readable DOL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TrackInfo {
    pub index: u64,
    pub entry_va: u64,
    pub size_va: u64,
    pub loop_end_va: u64,
    pub size: Option<u32>,
    pub loop_start: Option<u32>,
    pub loop_end: Option<u32>,
}

/// The table read out of a DOL: track file name to its record, in table order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DolTable {
    pub tracks: Vec<(String, TrackInfo)>,
    /// The DOL that was read, or None when no DOL was found.
    pub dol_path: Option<PathBuf>,
}

impl DolTable {
    pub fn get(&self, name: &str) -> Option<&TrackInfo> {
        self.tracks
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, info)| info)
    }
}

fn serialize_tracks<S: Serializer>(
    tracks: &[(String, TrackInfo)],
    s: S,
) -> Result<S::Ok, S::Error> {
    s.collect_map(tracks.iter().map(|(name, info)| (name, info)))
}

impl Serialize for DolTable {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut st = s.serialize_struct("DolTable", 2)?;
        st.serialize_field("tracks", &TracksMap(&self.tracks))?;
        st.serialize_field("dol_path", &self.dol_path)?;
        st.end()
    }
}

struct TracksMap<'a>(&'a [(String, TrackInfo)]);

impl Serialize for TracksMap<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        serialize_tracks(self.0, s)
    }
}

/// The last path component, split on either separator (Python's `os.path.basename`
/// on Windows).
fn basename(s: &str) -> &str {
    s.rsplit(['/', '\\']).next().unwrap_or("")
}

/// Read the stream table from the DOL under `root`.
///
/// Returns an empty table with `dol_path` None when no DOL is found, and an
/// empty table with the path when the DOL cannot be read or has no table.
pub fn read_table(root: &Path) -> DolTable {
    let empty = |dol_path| DolTable {
        tracks: Vec::new(),
        dol_path,
    };
    let Some(path) = find_dol(root) else {
        return empty(None);
    };
    let Ok(bytes) = fs::read(&path) else {
        return empty(Some(path));
    };
    let Some(dol) = Dol::new(&bytes) else {
        return empty(Some(path));
    };

    // Sanity-check before trusting the address: entry 0 must name a track. It
    // is somewhere else in every version but the US one, and this may be called
    // without a game open (the music commands do), so search for it if need be.
    let mut table_va = TABLE_VA.load(Ordering::Relaxed);
    let first = dol.read_u32(table_va);
    let name = first.and_then(|v| dol.read_cstr(u64::from(v), 128));
    if !name.is_some_and(|n| n.starts_with(TRACK_PREFIX)) {
        match find_table(&dol) {
            Some(va) => table_va = va,
            None => return empty(Some(path)),
        }
    }

    let mut tracks: Vec<(String, TrackInfo)> = Vec::new();
    for i in 0..MAX_ENTRIES {
        let va = table_va + i * ENTRY_SIZE;
        let Some(ptr) = dol.read_u32(va) else { break };
        if ptr < 0x8000_0000 {
            break;
        }
        let Some(s) = dol.read_cstr(u64::from(ptr), 128) else {
            break;
        };
        if !s.starts_with(TRACK_PREFIX) {
            break;
        }
        let size = dol.read_u32(va + 4);
        let loop_start = dol.read_u32(va + 8);
        let loop_end = dol.read_u32(va + 12);
        let base = basename(&s);
        if tracks.iter().any(|(n, _)| n == base) {
            continue; // the demos point their unused slots at the first track
        }
        let info = TrackInfo {
            index: i,
            entry_va: va,
            size_va: va + 4,
            loop_end_va: va + 12,
            size,
            loop_start,
            loop_end,
        };
        tracks.push((base.to_string(), info));
    }
    DolTable {
        tracks,
        dol_path: Some(path),
    }
}

/// Gecko 04 write lines that repoint a track's stream length.
pub fn gecko_for_length(info: &TrackInfo, new_size: u64) -> Vec<String> {
    vec![
        format!(
            "{:08X} {:08X}",
            0x0400_0000 | (info.size_va & 0x01FF_FFFF),
            new_size
        ),
        format!(
            "{:08X} {:08X}",
            0x0400_0000 | (info.loop_end_va & 0x01FF_FFFF),
            new_size
        ),
    ]
}
