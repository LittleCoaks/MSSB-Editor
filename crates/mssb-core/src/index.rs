//! Port of zzzzdat/descriptors.py: finding every ZZZZ.dat entry descriptor in
//! the game's executables.
//!
//! ZZZZ.dat has no table of contents. Each asset is described by a 16-byte
//! record baked into main.dol or one of the RELs, and passed to ARAMTransfer
//! (0x800A70DC) when the game wants it:
//!
//! ```text
//! u16 pad;            // always 0
//! u8  repeat_bits;    // LZSS length field width  (0 = stored)
//! u8  lookback_bits;  // LZSS distance field width (0 = stored)
//! u32 flags_size;     // bits 28-31: 4 = compressed, 0 = stored; bits 0-27: decompressed size
//! u32 offset;         // byte offset inside ZZZZ.dat (always 0x800 aligned)
//! u32 disc_size;      // bytes to read from the archive
//! ```
//!
//! Entries 0-2 of the table at 0x800E8AA8 describe menus/game/debug.rel inside
//! aaaa.dat instead (the game picks the archive with s32ProgId / s32DataId), and
//! they are the only descriptors that do not point at ZZZZ.dat.
//!
//! This module scans the binaries for records of that shape, names each one
//! after the nearest symbol in config/GYQE01/**/symbols.txt, and writes an index.
//!
//! Addresses here are the US build's. Every version keeps the same tables
//! somewhere else, so which addresses to scan relative to (the RELs' slots in
//! aaaa.dat, and the tables whose offsets are relative to a chunk of the
//! archive) comes from the layout passed in, and every build gets its own
//! index file ([`index_path_for`]).
//!
//! Deliberate differences from Python:
//!
//! * Binary reads are bounds-checked. A section that runs past the end of its
//!   binary is scanned only as far as the data goes (Python raised).
//! * Symbol addresses and sizes that do not fit in a `u64` are read as 0.
//! * Scans that need `lzss::decompress_ex` return an error until it is ported
//!   (see [`decompress_ex`]).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::config::{data_dir, index_dir};
use crate::game::{Archive, Game, ImageReader, ARCHIVE_NAME, GAME_ID};
use crate::lzss;
use crate::versions::Version;

/// `flags` value of a compressed record.
pub const FLAG_COMPRESSED: u32 = 4;

/// The three REL modules, in the order they are read: (module, file name).
pub const REL_MODULES: [(&str, &str); 3] = [
    ("game", "game.rel"),
    ("menus", "menus.rel"),
    ("debug", "debug.rel"),
];

/// The name Python gives the REL section with index `i` (`.sec{i}` when unknown).
fn rel_section_name(i: usize) -> String {
    match i {
        1 => ".text".to_string(),
        2 => ".ctors".to_string(),
        3 => ".dtors".to_string(),
        4 => ".rodata".to_string(),
        5 => ".data".to_string(),
        6 => ".bss".to_string(),
        _ => format!(".sec{i}"),
    }
}

/// One entry of ZZZZ.dat, or of aaaa.dat or a disc file kept beside it.
///
/// Field order and names are the index JSON's keys, in this order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub id: u64,
    pub offset: u64,
    pub disc_size: u64,
    pub size: u64,
    pub flags: u32,
    pub lookback_bits: u32,
    pub repeat_bits: u32,
    #[serde(default)]
    pub name: String,
    /// "module:section:addr symbol+off" for each record that points here.
    #[serde(default)]
    pub refs: Vec<String>,
    #[serde(default = "default_archive")]
    pub archive: String,
    /// Filled in by classify (formats.identify).
    #[serde(default)]
    pub kind: String,
    /// Textures found inside.
    #[serde(default)]
    pub ntex: u64,
    /// Container sections.
    #[serde(default)]
    pub nsec: u64,
    /// Embedded asset name (e.g. stadium0.gpc).
    #[serde(default)]
    pub label: String,
    /// All embedded .gpc/.tpl names.
    #[serde(default)]
    pub names: Vec<String>,
    /// Community name from index/known_names.json.
    #[serde(default)]
    pub known: String,
    /// Audio streams found inside.
    #[serde(default)]
    pub naud: u64,
    /// Index of the texture that best represents the entry.
    #[serde(default)]
    pub thumb: i64,
    /// A referenced entry with the same content (twins.py), or -1.
    #[serde(default = "minus_one")]
    pub twin: i64,
    /// What an unreferenced file is (twins.py).
    #[serde(default)]
    pub tag: String,
    /// What the file is for people (catalog.categorise), e.g. "character model".
    #[serde(default)]
    pub category: String,
}

fn default_archive() -> String {
    ARCHIVE_NAME.to_string()
}

fn minus_one() -> i64 {
    -1
}

impl Entry {
    /// An entry with the fields the scan sets. Everything else is at its Python default.
    pub fn new(
        id: u64,
        offset: u64,
        disc_size: u64,
        size: u64,
        flags: u32,
        lookback_bits: u32,
        repeat_bits: u32,
    ) -> Entry {
        Entry {
            id,
            offset,
            disc_size,
            size,
            flags,
            lookback_bits,
            repeat_bits,
            name: String::new(),
            refs: Vec::new(),
            archive: default_archive(),
            kind: String::new(),
            ntex: 0,
            nsec: 0,
            label: String::new(),
            names: Vec::new(),
            known: String::new(),
            naud: 0,
            thumb: 0,
            twin: -1,
            tag: String::new(),
            category: String::new(),
        }
    }

    /// Best symbol hint: "module symbol+off" of the first reference. A reference
    /// from a scan (`scan:` or `disc:`) is returned whole.
    pub fn symbol(&self) -> String {
        let Some(first) = self.refs.first() else {
            return String::new();
        };
        if first.starts_with("scan:") || first.starts_with("disc:") {
            return first.clone();
        }
        let module = first.split(':').next().unwrap_or_default();
        match first.split_once(' ') {
            Some((_, rest)) => format!("{module} {rest}"),
            None => module.to_string(),
        }
    }

    /// The module of the first reference ("" when there is none).
    pub fn module(&self) -> &str {
        self.refs
            .first()
            .and_then(|r| r.split(':').next())
            .unwrap_or_default()
    }

    /// True for a compressed record (flags == 4).
    pub fn compressed(&self) -> bool {
        self.flags == FLAG_COMPRESSED
    }

    /// One past the record's last byte in the archive (`offset + disc_size`).
    pub fn end(&self) -> u64 {
        self.offset + self.disc_size
    }
}

/// One named symbol: (address, name, size).
pub type Sym = (u64, String, u64);

/// The symbols of each module, by section name, sorted by address.
pub type SymbolTable = BTreeMap<String, Vec<Sym>>;

/// Symbols by module ("dol", "game", "menus", "debug"), then section.
pub type SymbolTables = BTreeMap<String, SymbolTable>;

/// One section of a binary: file offset, length, section name and base address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub offset: usize,
    pub len: usize,
    pub name: String,
    pub base: u64,
}

/// An executable (main.dol or a REL) and the sections to scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binary {
    pub module: String,
    pub path: PathBuf,
    pub data: Vec<u8>,
    pub sections: Vec<Section>,
}

/// The layout facts the scan reads.
///
/// TODO(port): needs layout. Replace this with the `layout::Layout` fields once
/// layout.rs is ported. Until then the caller fills it in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScanLayout {
    /// The REL slots in aaaa.dat: module -> (offset, compressed size, size).
    pub rels: BTreeMap<String, (u64, u64, u64)>,
    /// Records in aaaa.dat, by (offset, disc_size), with their names.
    pub aaaa_entries: BTreeMap<(u64, u64), String>,
    /// Tables whose offsets are relative to a chunk of the archive:
    /// (table address, entry count, base offset), in the order they are checked.
    pub relative_tables: Vec<(u64, u64, u64)>,
}

/// Big-endian u32 at `off`.
fn be32(d: &[u8], off: usize) -> Option<u32> {
    let b = d.get(off..off.checked_add(4)?)?;
    Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

/// Little-endian u32 at `off`.
fn le32(d: &[u8], off: usize) -> Option<u32> {
    let b = d.get(off..off.checked_add(4)?)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// Reads a symbols.txt file. Lines that do not match Python's pattern are skipped.
///
/// The pattern is `name = .section:0xADDR;` with an optional ` // attributes`,
/// where the attributes may hold `size:0xSIZE`.
pub fn load_symbols(path: &Path) -> Result<SymbolTable> {
    let mut out: SymbolTable = BTreeMap::new();
    if !path.exists() {
        return Ok(out);
    }
    let bytes = fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let text = String::from_utf8_lossy(&bytes);
    for line in text.lines() {
        let Some(sym) = parse_symbol_line(line) else {
            continue;
        };
        out.entry(sym.0).or_default().push(sym.1);
    }
    for syms in out.values_mut() {
        syms.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    }
    Ok(out)
}

/// Parses one symbols.txt line into (section, symbol). See [`load_symbols`].
fn parse_symbol_line(line: &str) -> Option<(String, Sym)> {
    // name: the run of non-space characters, then " = "
    let (name, rest) = line.split_once(' ')?;
    if name.is_empty() {
        return None;
    }
    let rest = rest.strip_prefix("= ")?;
    // section: ".word" (a dot and word characters)
    let rest = rest.strip_prefix('.')?;
    let sec_len = rest
        .char_indices()
        .find(|&(_, c)| !(c.is_alphanumeric() || c == '_'))
        .map(|(i, _)| i)
        .unwrap_or(rest.len());
    if sec_len == 0 {
        return None;
    }
    let section = format!(".{}", &rest[..sec_len]);
    let rest = rest[sec_len..].strip_prefix(":0x")?;
    // address: hex digits, then ";"
    let hex_len = rest.chars().take_while(|c| c.is_ascii_hexdigit()).count();
    if hex_len == 0 {
        return None;
    }
    let addr = u64::from_str_radix(&rest[..hex_len], 16).ok()?;
    let rest = rest[hex_len..].strip_prefix(';')?;
    // optional attributes after " // "
    let attrs = rest.strip_prefix(" // ");
    let size = attrs
        .and_then(|a| a.find("size:0x").map(|i| &a[i + "size:0x".len()..]))
        .map(|s| {
            s.chars()
                .take_while(|c| c.is_ascii_hexdigit())
                .collect::<String>()
        })
        .filter(|h| !h.is_empty())
        .map(|h| u64::from_str_radix(&h, 16).unwrap_or(0))
        .unwrap_or(0);
    Some((section, (addr, name.to_string(), size)))
}

/// The symbol at or just before `addr`, and how far past it `addr` is.
pub fn nearest_symbol(syms: &[Sym], addr: u64) -> Option<(&str, u64)> {
    // bisect_right on (addr, "￿", 0): the count of symbols that sort at or before it
    let i = syms.partition_point(|s| (s.0, s.1.as_str(), s.2) <= (addr, "\u{ffff}", 0));
    if i == 0 {
        return None;
    }
    let s = &syms[i - 1];
    Some((s.1.as_str(), addr.saturating_sub(s.0)))
}

/// Parses main.dol's section table into scan sections.
///
/// Text sections are the first seven. MetroWerks DOLs put extab/extabindex first
/// among the data sections; they hold exception tables, never descriptors.
pub fn load_dol_sections(d: &[u8]) -> Result<Vec<Section>> {
    if d.len() < 0xD8 {
        bail!(
            "main.dol is {} bytes; its section table needs 0xD8",
            d.len()
        );
    }
    let mut secs = Vec::new();
    let mut data_idx = 0usize;
    for i in 0..18usize {
        let o = be32(d, i * 4).unwrap_or(0);
        let a = be32(d, 0x48 + i * 4).unwrap_or(0);
        let s = be32(d, 0x90 + i * 4).unwrap_or(0);
        if s == 0 {
            continue;
        }
        let name = if i < 7 {
            ".text".to_string()
        } else {
            let n = match data_idx {
                0 => "extab",
                1 => "extabindex",
                _ => ".data",
            };
            data_idx += 1;
            n.to_string()
        };
        secs.push(Section {
            offset: o as usize,
            len: s as usize,
            name,
            base: a as u64,
        });
    }
    Ok(secs)
}

/// Reads main.dol from disk.
pub fn load_dol(path: &Path) -> Result<Binary> {
    let data = fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let sections = load_dol_sections(&data)?;
    Ok(Binary {
        module: "dol".to_string(),
        path: path.to_path_buf(),
        data,
        sections,
    })
}

/// Parses a REL's section table into scan sections (base address 0).
pub fn load_rel_bytes(module: &str, d: &[u8]) -> Result<Binary> {
    if d.len() < 20 {
        bail!(
            "{module}.rel is {} bytes; too short for its header",
            d.len()
        );
    }
    let num = be32(d, 12).unwrap_or(0) as usize;
    let sec_off = be32(d, 16).unwrap_or(0) as usize;
    let mut secs = Vec::new();
    for i in 0..num {
        let at = sec_off
            .checked_add(i * 8)
            .ok_or_else(|| anyhow!("{module}.rel section table overflows"))?;
        let (Some(o), Some(s)) = (be32(d, at), be32(d, at + 4)) else {
            bail!("{module}.rel section table runs past the end of the file");
        };
        let o = o & !3;
        if s != 0 && o != 0 {
            secs.push(Section {
                offset: o as usize,
                len: s as usize,
                name: rel_section_name(i),
                base: 0,
            });
        }
    }
    Ok(Binary {
        module: module.to_string(),
        path: PathBuf::from(format!("{module}.rel")),
        data: d.to_vec(),
        sections: secs,
    })
}

/// Reads a REL file from disk.
pub fn load_rel(module: &str, path: &Path) -> Result<Binary> {
    let data = fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    load_rel_bytes(module, &data)
}

/// main.dol read straight from a disc image (the image is the only source).
fn load_dol_from_image(iso: &Path) -> Result<Binary> {
    let mut reader = ImageReader::open(iso)?;
    let hdr = reader.read_at(0x420, 4)?;
    let dol_off = hdr
        .get(0..4)
        .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as u64)
        .ok_or_else(|| anyhow!("{} has no disc header", iso.display()))?;
    let head = reader.read_at(dol_off, 0x100)?;
    if head.len() < 0xD8 {
        bail!("{} has a short main.dol header", iso.display());
    }
    let len = (0..18usize)
        .filter_map(|i| {
            let o = be32(&head, i * 4)?;
            let s = be32(&head, 0x90 + i * 4)?;
            (s != 0).then_some(o as u64 + s as u64)
        })
        .max()
        .unwrap_or(0x100);
    let data = reader.read_at(dol_off, len as usize)?;
    let sections = load_dol_sections(&data)?;
    Ok(Binary {
        module: "dol".to_string(),
        path: iso.to_path_buf(),
        data,
        sections,
    })
}

/// main.dol and the three RELs. The RELs are extracted files when the game
/// folder has them, otherwise they are decompressed out of aaaa.dat, from the
/// REL slots `layout` gives for this build.
pub fn load_binaries(game: &Game, layout: &ScanLayout) -> Result<Vec<Binary>> {
    let mut bins = Vec::new();
    if let Some(dol) = game.dol_path() {
        bins.push(load_dol(&dol)?);
    } else if let Some(iso) = &game.iso {
        bins.push(load_dol_from_image(iso)?);
    }
    let mut aaaa: Option<Vec<u8>> = None;
    for (module, fname) in REL_MODULES {
        let mut data = game.read_file(fname);
        if data.is_none() {
            if let Some(&(off, cs, size)) = layout.rels.get(module) {
                if aaaa.is_none() {
                    aaaa = Some(game.read_file("aaaa.dat").unwrap_or_default());
                }
                if let Some(blob) = aaaa.as_deref().filter(|b| !b.is_empty()) {
                    let start = (off as usize).min(blob.len());
                    let end = (off as usize).saturating_add(cs as usize).min(blob.len());
                    let out = lzss::decompress(&blob[start..end], 0xB, 4, size as usize)?;
                    data = Some(out);
                }
            }
        }
        if let Some(d) = data.filter(|d| !d.is_empty()) {
            bins.push(load_rel_bytes(module, &d)?);
        }
    }
    Ok(bins)
}

/// True when the four words could be an entry descriptor.
///
/// `p` is the record's first word (pad, the two bit counts), `fs` the flags and
/// size, `off` the offset and `cs` the disc size. `align` is the offset's
/// alignment mask: 0x7FF for ZZZZ.dat, 0x1F inside a chunk of ARAM.
pub fn looks_like_descriptor(
    p: u64,
    fs: u64,
    off: u64,
    cs: u64,
    archive_size: u64,
    align: u64,
) -> bool {
    if p >> 16 != 0 {
        return false;
    }
    let flag = fs >> 28;
    let size = fs & 0x0FFF_FFFF;
    let rb = (p >> 8) & 0xFF;
    let lb = p & 0xFF;
    if off & align != 0 || off >= archive_size || cs == 0 || size == 0 {
        return false;
    }
    if off + cs > archive_size {
        return false;
    }
    if flag == 0 {
        // stored: tiny sizes and offset==size are number tables, not descriptors
        return p == 0 && cs >= size && cs - size < 32 && size >= 0x80 && off != cs;
    }
    if flag == FLAG_COMPRESSED as u64 {
        return (8..=16).contains(&lb) && (2..=8).contains(&rb) && cs <= size;
    }
    false
}

/// The symbols that name addresses in `b`'s section `secname`.
///
/// DOL symbols carry absolute addresses, so every DOL section shares one merged,
/// sorted list. REL symbols are section-relative.
fn symbol_lookup_for(symtabs: &SymbolTables, b: &Binary, secname: &str) -> Vec<Sym> {
    if b.module == "dol" {
        let mut merged: Vec<Sym> = symtabs
            .get("dol")
            .map(|m| m.values().flatten().cloned().collect())
            .unwrap_or_default();
        merged.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
        return merged;
    }
    symtabs
        .get(&b.module)
        .and_then(|m| m.get(secname))
        .cloned()
        .unwrap_or_default()
}

/// A descriptor: (pad and bit counts, flags and size, offset, disc size).
pub type Descriptor = (u64, u64, u64, u64);

/// Finds the descriptors in one binary: returns each hit and its reference
/// string (`module:section:addr symbol+off`).
///
/// `relative_tables` lists the tables whose offsets are relative to a chunk of
/// the archive. A record in one of them is checked with 32-byte alignment, and
/// its offset is shifted by the chunk's base.
pub fn scan_binary(
    b: &Binary,
    archive_size: u64,
    symtabs: &SymbolTables,
    relative_tables: &[(u64, u64, u64)],
) -> Vec<(Descriptor, String)> {
    let mut hits = Vec::new();
    let d = &b.data;
    let mut cache: HashMap<String, Vec<Sym>> = HashMap::new();
    for sec in &b.sections {
        // descriptors are data, never code or exception tables
        if matches!(sec.name.as_str(), ".text" | "extab" | "extabindex") {
            continue;
        }
        let syms = cache
            .entry(sec.name.clone())
            .or_insert_with(|| symbol_lookup_for(symtabs, b, &sec.name));
        let end = sec.offset.saturating_add(sec.len);
        let mut i = sec.offset;
        while i.saturating_add(16) <= end && i + 16 <= d.len() {
            let (Some(p), Some(fs), Some(off), Some(cs)) =
                (be32(d, i), be32(d, i + 4), be32(d, i + 8), be32(d, i + 12))
            else {
                break;
            };
            let (p, fs, off, cs) = (p as u64, fs as u64, off as u64, cs as u64);
            let addr = sec.base + (i - sec.offset) as u64;
            let mut rel = None;
            for &(tva, count, tbase) in relative_tables {
                if b.module == "dol"
                    && tva <= addr
                    && addr < tva + count * 16
                    && (addr - tva).is_multiple_of(16)
                {
                    rel = Some(tbase);
                }
            }
            if let Some(rel) = rel {
                // ARAM-relative: 32-byte aligned within the chunk
                if looks_like_descriptor(p, fs, off, cs, archive_size.saturating_sub(rel), 0x1F) {
                    let r = reference(b, &sec.name, addr, syms);
                    hits.push(((p, fs, off + rel, cs), r));
                }
                i += 16;
                continue;
            }
            if looks_like_descriptor(p, fs, off, cs, archive_size, 0x7FF) {
                let r = reference(b, &sec.name, addr, syms);
                hits.push(((p, fs, off, cs), r));
                i += 16;
            } else {
                i += 4;
            }
        }
    }
    hits
}

/// The reference string for a hit at `addr`: "module:section:0xaddr symbol+off".
fn reference(b: &Binary, secname: &str, addr: u64, syms: &[Sym]) -> String {
    let mut r = format!("{}:{}:{:#x}", b.module, secname, addr);
    if let Some((name, delta)) = nearest_symbol(syms, addr) {
        if delta != 0 {
            r.push_str(&format!(" {name}+{delta:#x}"));
        } else {
            r.push_str(&format!(" {name}"));
        }
    }
    r
}

/// Parses a reference's `module:section:0xaddr` part. `None` when it is not that shape.
fn parse_ref(r: &str) -> Option<(String, String, u64)> {
    let head = r.split(' ').next()?;
    let parts: Vec<&str> = head.split(':').collect();
    if parts.len() != 3 {
        return None;
    }
    let hex = parts[2]
        .strip_prefix("0x")
        .or_else(|| parts[2].strip_prefix("0X"))
        .unwrap_or(parts[2]);
    let addr = u64::from_str_radix(hex, 16).ok()?;
    Some((parts[0].to_string(), parts[1].to_string(), addr))
}

/// True when a span overlaps one of the sorted spans, as Python's `collides` does.
fn collides(offset: u64, end: u64, spans: &[(u64, u64)]) -> bool {
    let i = spans.partition_point(|s| *s <= (offset, 1u64 << 40));
    if i < spans.len() && spans[i].0 < end {
        return true;
    }
    i > 0 && spans[i - 1].1 > offset
}

/// Why a stream could not be decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DecodeError {
    /// The stream is not valid LZSS. Python raised ValueError here.
    #[allow(dead_code)] // constructed by the decoder once it is ported
    Undecodable,
    /// The decoder is not ported yet.
    NotPorted,
}

/// Decodes an LZSS stream without knowing how far it reaches. Returns the bytes
/// and how many input bytes were used. With `out_size` set, decodes exactly that
/// many output bytes. With `tolerant`, stops at the first invalid code.
///
/// TODO(port): needs lzss::decompress_ex. The Python function is
/// `decompress_ex(data, lookback_bits, repeat_bits, out_size, max_out, tolerant)`.
/// Until it is ported every call returns [`DecodeError::NotPorted`], and the two
/// archive scans return an error instead of guessing.
fn decompress_ex(
    _data: &[u8],
    _lookback_bits: u32,
    _repeat_bits: u32,
    _out_size: Option<usize>,
    _tolerant: bool,
) -> Result<(Vec<u8>, usize), DecodeError> {
    Err(DecodeError::NotPorted)
}

/// `decompress_ex` with the scans' error rule: `Ok(None)` for a stream that
/// does not decode, `Err` when the decoder is not ported.
fn try_decode(
    data: &[u8],
    lb: u32,
    rb: u32,
    out_size: Option<usize>,
    tolerant: bool,
) -> Result<Option<(Vec<u8>, usize)>> {
    match decompress_ex(data, lb, rb, out_size, tolerant) {
        Ok(v) => Ok(Some(v)),
        Err(DecodeError::Undecodable) => Ok(None),
        Err(DecodeError::NotPorted) => Err(anyhow!(
            "TODO(port): needs lzss::decompress_ex, which is not ported yet"
        )),
    }
}

/// Keeps the descriptors that are demonstrably real.
///
/// Compressed entries are checked by decoding their first `probe` bytes.
/// Stored entries cannot be checked that way, so they are judged by the table
/// they sit in: descriptors are laid out as contiguous 16-byte records, and a
/// table containing a record that fails to decode, or that collides with a
/// verified entry, is not a descriptor table at all (e.g. the .adp streaming
/// sizes in debug.rel happen to fit the shape). Stored records from healthy
/// tables are accepted largest-table-first as long as they do not overlap
/// anything already accepted.
///
/// Entries outside ZZZZ.dat pass through unchanged. The result is sorted by
/// (offset, disc size), then the pass-through entries, and renumbered.
pub fn verify_entries(entries: Vec<Entry>, archive: &Archive, probe: u64) -> Vec<Entry> {
    let (cands, passthrough): (Vec<usize>, Vec<usize>) =
        (0..entries.len()).partition(|&i| entries[i].archive == ARCHIVE_NAME);

    let mut failed = vec![false; entries.len()];
    for &i in &cands {
        let e = &entries[i];
        if !e.compressed() {
            continue;
        }
        let want = e.size.min(probe);
        let need = e.disc_size.min(want * 2 + 64);
        let decoded = archive.read(e.offset, need).ok().and_then(|data| {
            lzss::decompress(&data, e.lookback_bits, e.repeat_bits, want as usize).ok()
        });
        if decoded.is_none_or(|out| out.len() as u64 != want) {
            failed[i] = true;
        }
    }
    let verified: Vec<usize> = cands
        .iter()
        .copied()
        .filter(|&i| entries[i].compressed() && !failed[i])
        .collect();

    // Group refs into contiguous tables: same module+section, 16 bytes apart.
    let mut by_addr: BTreeMap<(String, String, u64), usize> = BTreeMap::new();
    for &i in &cands {
        for r in &entries[i].refs {
            if let Some(key) = parse_ref(r) {
                by_addr.insert(key, i);
            }
        }
    }
    let keys: Vec<(String, String, u64)> = by_addr.keys().cloned().collect();
    let mut seen: HashSet<(String, String, u64)> = HashSet::new();
    let mut tables: Vec<Vec<usize>> = Vec::new();
    for key in keys {
        if seen.contains(&key) {
            continue;
        }
        let (module, sec, mut addr) = key;
        let mut table = Vec::new();
        while let Some(&idx) = by_addr.get(&(module.clone(), sec.clone(), addr)) {
            seen.insert((module.clone(), sec.clone(), addr));
            table.push(idx);
            addr += 16;
        }
        tables.push(table);
    }

    let mut spans: Vec<(u64, u64)> = verified
        .iter()
        .map(|&i| (entries[i].offset, entries[i].end()))
        .collect();
    spans.sort();

    let mut healthy: Vec<&Vec<usize>> = Vec::new();
    for t in &tables {
        let bad = t.iter().any(|&i| failed[i])
            || t.iter().any(|&i| {
                !entries[i].compressed() && collides(entries[i].offset, entries[i].end(), &spans)
            });
        if !bad {
            healthy.push(t);
        }
    }
    healthy.sort_by_key(|t| std::cmp::Reverse(t.len()));

    let mut in_accepted = vec![false; entries.len()];
    let mut accepted: Vec<usize> = Vec::new();
    for &i in &verified {
        in_accepted[i] = true;
        accepted.push(i);
    }
    let mut acc_spans = spans.clone();
    for t in healthy {
        for &i in t {
            let e = &entries[i];
            if e.compressed() || in_accepted[i] {
                continue;
            }
            if collides(e.offset, e.end(), &acc_spans) {
                continue;
            }
            in_accepted[i] = true;
            accepted.push(i);
            let span = (e.offset, e.end());
            let pos = acc_spans.partition_point(|s| *s <= span);
            acc_spans.insert(pos, span);
        }
    }

    accepted.sort_by_key(|&i| (entries[i].offset, entries[i].disc_size));
    let mut keep = accepted;
    keep.extend(passthrough);

    let mut slots: Vec<Option<Entry>> = entries.into_iter().map(Some).collect();
    let mut out = Vec::with_capacity(keep.len());
    for (n, &i) in keep.iter().enumerate() {
        if let Some(mut e) = slots[i].take() {
            e.id = n as u64;
            out.push(e);
        }
    }
    out
}

/// Builds the index of ZZZZ.dat's entries from the binaries.
///
/// `config_dir` is the decomp's `config/GYQE01` folder (for symbol names), or
/// `None`. Symbols are used only for the US build (or an unknown build): on
/// another build the same addresses mean something else, so entries are named
/// by address.
///
/// Entries come back sorted: ZZZZ.dat first, then by offset and size, numbered
/// from 0. An entry with no name is named by its offset.
pub fn build_index(
    archive_size: u64,
    game: &Game,
    layout: &ScanLayout,
    config_dir: Option<&Path>,
) -> Result<Vec<Entry>> {
    let use_symbols = game.version.as_ref().is_none_or(|v| v.us());
    let cd = match config_dir {
        Some(c) if use_symbols => Some(c),
        _ => None,
    };
    let mut symtabs: SymbolTables = BTreeMap::new();
    symtabs.insert(
        "dol".to_string(),
        match cd {
            Some(c) => load_symbols(&c.join("symbols.txt"))?,
            None => SymbolTable::new(),
        },
    );
    for (module, _) in REL_MODULES {
        symtabs.insert(
            module.to_string(),
            match cd {
                Some(c) => load_symbols(&c.join(module).join("symbols.txt"))?,
                None => SymbolTable::new(),
            },
        );
    }

    let mut seen: HashMap<(u64, u64, u64, u64), usize> = HashMap::new();
    let mut found: Vec<Entry> = Vec::new();
    for b in load_binaries(game, layout)? {
        for ((p, fs, off, cs), r) in
            scan_binary(&b, archive_size, &symtabs, &layout.relative_tables)
        {
            let key = (off, cs, fs, p);
            let idx = match seen.get(&key) {
                Some(&i) => i,
                None => {
                    let mut e = Entry::new(
                        0,
                        off,
                        cs,
                        fs & 0x0FFF_FFFF,
                        (fs >> 28) as u32,
                        (p & 0xFF) as u32,
                        ((p >> 8) & 0xFF) as u32,
                    );
                    if let Some(name) = layout.aaaa_entries.get(&(off, cs)) {
                        e.archive = "aaaa.dat".to_string();
                        e.name = name.clone();
                    }
                    found.push(e);
                    let i = found.len() - 1;
                    seen.insert(key, i);
                    i
                }
            };
            let e = &mut found[idx];
            if !e.refs.contains(&r) {
                e.refs.push(r);
            }
        }
    }

    found.sort_by_key(|e| (e.archive != ARCHIVE_NAME, e.offset, e.disc_size));
    for (i, e) in found.iter_mut().enumerate() {
        e.id = i as u64;
        if e.name.is_empty() {
            e.name = format!("{:08x}", e.offset);
        }
    }
    Ok(found)
}

/// ADGC magic: sound-bank files start with it.
const ADGC_MAGIC: &[u8] = b"AdGCForm";

/// Finds sound-bank files in the archive.
///
/// Each starts with 'AdGCForm', preceded by an 8-byte little-endian fingerprint
/// `{flags|size, compression params}`. They are packed back to back and are not
/// 0x800-aligned, so they never match the descriptor scan; the compressed size is
/// recovered by decoding the stream.
pub fn scan_adgc(archive: &Archive, log: &mut dyn FnMut(&str)) -> Result<Vec<Entry>> {
    let chunk: u64 = 16 << 20;
    let mut hits: BTreeSet<u64> = BTreeSet::new();
    let mut off: u64 = 0;
    while off < archive.size {
        let want = (chunk + 16).min(archive.size - off);
        let b = archive.read(off, want)?;
        for pos in 0..b.len() {
            if b[pos..].starts_with(ADGC_MAGIC) {
                hits.insert(off + pos as u64);
            }
        }
        off += chunk;
    }
    let mut out = Vec::new();
    for h in hits {
        if h < 8 {
            continue;
        }
        let hdr = archive.read(h - 8, 8)?;
        let (Some(fs), Some(ci)) = (le32(&hdr, 0), le32(&hdr, 4)) else {
            continue;
        };
        let fs = fs as u64;
        let flag = fs >> 28;
        let size = fs & 0x0FFF_FFFF;
        let lb = ci & 0xFF;
        let rb = (ci >> 8) & 0xFF;
        let mut start = h + ADGC_MAGIC.len() as u64; // the LZSS stream begins right after the magic
        let mut e = if flag == 0 || size == 0 {
            start = h;
            Entry::new(0, start, size, size, 0, 0, 0)
        } else {
            let raw_len = (size * 2 + 64).min(archive.size.saturating_sub(start));
            let raw = archive.read(start, raw_len)?;
            match try_decode(&raw, lb, rb, Some(size as usize), false)? {
                Some((_, used)) => Entry::new(0, start, used as u64, size, FLAG_COMPRESSED, lb, rb),
                None => {
                    log(&format!("  AdGCForm at {h:#x}: undecodable, skipped"));
                    continue;
                }
            }
        };
        e.refs = vec!["scan:AdGCForm".to_string()];
        out.push(e);
    }
    Ok(out)
}

/// Finds compressed streams in the archive that no known entry covers.
///
/// Brute force: at every 0x800 boundary in the gaps between known ZZZZ.dat
/// entries, try to decode `probe` bytes with each LZSS parameter set. A hit is
/// assumed to run to the next hit or the next known entry. Its decompressed size
/// is whatever the stream yields before the input ends, so sizes here are
/// approximate and may include some trailing junk decoded from padding.
pub fn scan_unreferenced(
    archive: &Archive,
    known: &[Entry],
    log: &mut dyn FnMut(&str),
    probe: u64,
) -> Result<Vec<Entry>> {
    let mut spans: Vec<(u64, u64)> = known
        .iter()
        .filter(|e| e.archive == ARCHIVE_NAME)
        .map(|e| (e.offset, e.end()))
        .collect();
    spans.sort();
    let mut gaps: Vec<(u64, u64)> = Vec::new();
    let mut cur = 0u64;
    for &(s, e) in &spans {
        if s > cur + 0x800 {
            gaps.push((cur, s));
        }
        cur = cur.max(e);
    }
    if cur < archive.size {
        gaps.push((cur, archive.size));
    }
    // (offset, lookback bits, repeat bits, end of the gap)
    let mut hits: Vec<(u64, u32, u32, u64)> = Vec::new();
    for &(g0, g1) in &gaps {
        let mut off = (g0 + 0x7FF) & !0x7FFu64;
        while off < g1 {
            let b = archive.read(off, 0x1000.min(archive.size.saturating_sub(off)))?;
            for (lb, rb) in [(0xB, 4), (0xE, 5)] {
                if let Some((o, _)) = try_decode(&b, lb, rb, Some(probe as usize), false)? {
                    if o.len() as u64 == probe {
                        hits.push((off, lb, rb, g1));
                        break;
                    }
                }
            }
            off += 0x800;
        }
    }
    log(&format!(
        "  probe: {} unreferenced streams in {} gaps",
        hits.len(),
        gaps.len()
    ));
    let mut out = Vec::new();
    for i in 0..hits.len() {
        let (off, lb, rb, g1) = hits[i];
        let end = if i + 1 < hits.len() && hits[i + 1].0 < g1 {
            hits[i + 1].0
        } else {
            g1
        };
        let raw = archive.read(off, end.saturating_sub(off))?;
        let Some((o, used)) = try_decode(&raw, lb, rb, None, true)? else {
            bail!("tolerant decode failed at {off:#x}");
        };
        if (o.len() as u64) < probe {
            continue;
        }
        let mut e = Entry::new(0, off, used as u64, o.len() as u64, FLAG_COMPRESSED, lb, rb);
        e.refs = vec!["scan:lzss-probe".to_string()];
        out.push(e);
    }
    Ok(out)
}

/// Parses a hex key from the names file (Python's `int(k, 16)`).
fn parse_hex_key(k: &str) -> Result<u64> {
    let t = k.trim();
    let t = t
        .strip_prefix("0x")
        .or_else(|| t.strip_prefix("0X"))
        .unwrap_or(t);
    u64::from_str_radix(t, 16).with_context(|| format!("names key {k:?} is not hex"))
}

/// Community names, plus the editor's own identifications from `editor_names.json`
/// next to `path`. The community file wins where both name an address.
pub fn load_known_names(path: &Path) -> Result<BTreeMap<u64, String>> {
    let mut out = BTreeMap::new();
    for p in [path.with_file_name("editor_names.json"), path.to_path_buf()] {
        if !p.exists() {
            continue;
        }
        let text = fs::read_to_string(&p).with_context(|| format!("reading {}", p.display()))?;
        let doc: Value =
            serde_json::from_str(&text).with_context(|| format!("parsing {}", p.display()))?;
        if let Some(Value::Object(names)) = doc.get("names") {
            for (k, v) in names {
                let key = parse_hex_key(k)?;
                if let Some(s) = v.as_str() {
                    out.insert(key, s.to_string());
                }
            }
        }
    }
    Ok(out)
}

/// The index file of one build: the shipped one when there is one, else the
/// copy in the data folder (built on the user's machine and kept where it can be
/// written). `None` means the US build.
pub fn index_path_for(version: Option<&Version>) -> PathBuf {
    let key = version.map(|v| v.key.as_str()).unwrap_or(GAME_ID);
    let shipped = index_dir().join(format!("{key}.json"));
    if shipped.exists() {
        shipped
    } else {
        data_dir().join("index").join(format!("{key}.json"))
    }
}

/// The shipped index of the US build (`index/GYQE01.json`).
pub fn default_index_path() -> PathBuf {
    index_dir().join(format!("{GAME_ID}.json"))
}

/// The index file's entries. The `meta` key is read by [`load_meta`].
#[derive(Deserialize)]
struct IndexFile {
    entries: Vec<Entry>,
}

/// Writes the index as `{"meta": ..., "entries": [...]}` with one-space indentation.
pub fn save_index(entries: &[Entry], path: &Path, meta: Option<&Map<String, Value>>) -> Result<()> {
    #[derive(Serialize)]
    struct Doc<'a> {
        meta: &'a Map<String, Value>,
        entries: &'a [Entry],
    }
    let empty = Map::new();
    let doc = Doc {
        meta: meta.unwrap_or(&empty),
        entries,
    };
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    let mut out = Vec::new();
    let formatter = serde_json::ser::PrettyFormatter::with_indent(b" ");
    let mut ser = serde_json::Serializer::with_formatter(&mut out, formatter);
    serde::Serialize::serialize(&doc, &mut ser).context("encoding the index")?;
    fs::write(path, out).with_context(|| format!("writing {}", path.display()))
}

/// Reads the entries of an index file.
pub fn load_index(path: &Path) -> Result<Vec<Entry>> {
    let text = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let doc: IndexFile =
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
    Ok(doc.entries)
}

/// The header of an index file (archive size, when it was built, the build's
/// layout) without its entries. Empty when there is no index, or it cannot be read.
pub fn load_meta(path: &Path) -> Map<String, Value> {
    let Ok(text) = fs::read_to_string(path) else {
        return Map::new();
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(mut doc)) => match doc.remove("meta") {
            Some(Value::Object(m)) => m,
            _ => Map::new(),
        },
        _ => Map::new(),
    }
}

/// How much of ZZZZ.dat the found descriptors account for.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Coverage {
    /// Bytes of ZZZZ.dat under a descriptor.
    pub covered: u64,
    /// The archive's size.
    pub archive_size: u64,
    /// Descriptors that start inside another one.
    pub overlaps: u64,
    /// Gaps of more than 0x800 bytes.
    pub gaps: u64,
    /// Bytes in those gaps.
    pub gap_bytes: u64,
    /// The ten largest gaps, as (start, end).
    pub largest_gaps: Vec<(u64, u64)>,
}

/// Measures how much of ZZZZ.dat the entries account for.
///
/// Entries are 0x800-aligned, so gaps of 0x800 bytes or less are padding and are
/// not counted.
pub fn coverage(entries: &[Entry], archive_size: u64) -> Coverage {
    let mut spans: Vec<(u64, u64)> = entries
        .iter()
        .filter(|e| e.archive == ARCHIVE_NAME)
        .map(|e| (e.offset, e.end()))
        .collect();
    spans.sort();
    let mut covered = 0u64;
    let mut overlaps = 0u64;
    let mut gaps: Vec<(u64, u64)> = Vec::new();
    let mut cur = 0u64;
    for (mut s, e) in spans {
        if s < cur {
            overlaps += 1;
            s = cur;
        } else if s > cur {
            gaps.push((cur, s));
        }
        if e > s {
            covered += e - s;
            cur = e;
        }
    }
    if cur < archive_size {
        gaps.push((cur, archive_size));
    }
    let mut real: Vec<(u64, u64)> = gaps
        .into_iter()
        .filter(|(a, b)| b.saturating_sub(*a) > 0x800)
        .collect();
    let gap_bytes = real.iter().map(|(a, b)| b.saturating_sub(*a)).sum();
    let count = real.len() as u64;
    // Python sorts by start - end, so the largest gap comes first
    real.sort_by_key(|g| g.0 as i64 - g.1 as i64);
    real.truncate(10);
    Coverage {
        covered,
        archive_size,
        overlaps,
        gaps: count,
        gap_bytes,
        largest_gaps: real,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A descriptor's four words, packed big-endian.
    fn descriptor_bytes(p: u32, fs: u32, off: u32, cs: u32) -> Vec<u8> {
        let mut v = Vec::new();
        for w in [p, fs, off, cs] {
            v.extend_from_slice(&w.to_be_bytes());
        }
        v
    }

    #[test]
    fn a_compressed_record_is_a_descriptor() {
        // repeat 4, lookback 0xB, compressed size 0x1000 from 0x800-aligned offset 0x800
        let p = (4u64 << 8) | 0xB;
        let fs = (4u64 << 28) | 0x2000;
        assert!(looks_like_descriptor(p, fs, 0x800, 0x1000, 0x10000, 0x7FF));
        assert!(!looks_like_descriptor(p, fs, 0x801, 0x1000, 0x10000, 0x7FF));
        assert!(!looks_like_descriptor(p, fs, 0x800, 0x1000, 0x1000, 0x7FF));
    }

    #[test]
    fn a_stored_record_needs_a_zero_pad_and_a_number_table_shape() {
        // stored, size 0x80 with the disc size 0x90 (within 32 of the size)
        assert!(looks_like_descriptor(0, 0x80, 0x800, 0x90, 0x10000, 0x7FF));
        assert!(!looks_like_descriptor(
            0x0B04, 0x80, 0x800, 0x90, 0x10000, 0x7FF
        ));
        assert!(!looks_like_descriptor(
            0,
            0x80,
            0x800,
            0x80 + 32,
            0x10000,
            0x7FF
        ));
    }

    #[test]
    fn symbol_lines_parse_with_their_sizes() {
        let (sec, sym) = parse_symbol_line(
            "vsSituations = .data:0x800E8AA8; // type:object size:0x40 scope:global",
        )
        .expect("line parses");
        assert_eq!(sec, ".data");
        assert_eq!(sym, (0x800E_8AA8, "vsSituations".to_string(), 0x40));
        assert!(parse_symbol_line("not a symbol").is_none());
        assert!(parse_symbol_line("x = .text:0x; ").is_none());
    }

    #[test]
    fn nearest_symbol_finds_the_one_before_the_address() {
        let syms: Vec<Sym> = vec![(0x100, "a".into(), 0), (0x200, "b".into(), 0)];
        assert_eq!(nearest_symbol(&syms, 0x1F0), Some(("a", 0xF0)));
        assert_eq!(nearest_symbol(&syms, 0x200), Some(("b", 0)));
        assert_eq!(nearest_symbol(&syms, 0x50), None);
    }

    #[test]
    fn a_dol_section_table_names_text_then_data() {
        let mut d = vec![0u8; 0x100];
        // text section 0 at 0x100, length 0x20; data sections 7 and 8 (extab, extabindex)
        d[0x00..0x04].copy_from_slice(&0x100u32.to_be_bytes());
        d[0x90..0x94].copy_from_slice(&0x20u32.to_be_bytes());
        d[0x48..0x4C].copy_from_slice(&0x8000_3100u32.to_be_bytes());
        d[7 * 4..7 * 4 + 4].copy_from_slice(&0x200u32.to_be_bytes());
        d[0x90 + 7 * 4..0x90 + 7 * 4 + 4].copy_from_slice(&0x10u32.to_be_bytes());
        d[0x48 + 7 * 4..0x48 + 7 * 4 + 4].copy_from_slice(&0x8000_5600u32.to_be_bytes());
        let secs = load_dol_sections(&d).unwrap();
        assert_eq!(secs[0].name, ".text");
        assert_eq!(secs[1].name, "extab");
        assert_eq!(secs[1].base, 0x8000_5600);
        assert!(load_dol_sections(&[0u8; 10]).is_err());
    }

    #[test]
    fn scan_finds_a_stored_descriptor_in_a_data_section() {
        let mut body = vec![0u8; 0x40];
        body[0x10..0x20].copy_from_slice(&descriptor_bytes(0, 0x80, 0x800, 0x90));
        let b = Binary {
            module: "dol".to_string(),
            path: PathBuf::from("main.dol"),
            data: body,
            sections: vec![Section {
                offset: 0,
                len: 0x40,
                name: ".data".to_string(),
                base: 0x8010_0000,
            }],
        };
        let hits = scan_binary(&b, 0x10000, &SymbolTables::new(), &[]);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0, (0, 0x80, 0x800, 0x90));
        assert_eq!(hits[0].1, "dol:.data:0x80100010");
    }

    #[test]
    fn index_round_trips_through_its_json() {
        let mut e = Entry::new(3, 0x800, 0x1000, 0x2000, 4, 0xB, 4);
        e.name = "00000800".to_string();
        e.refs = vec!["game:.data:0x2bd4 vsSituations+0x83c".to_string()];
        e.twin = -1;
        let dir = std::env::temp_dir().join(format!("mssb-index-test-{}", std::process::id()));
        let path = dir.join("idx.json");
        let mut meta = Map::new();
        meta.insert("archive_size".into(), Value::from(0x10000));
        save_index(std::slice::from_ref(&e), &path, Some(&meta)).unwrap();
        let back = load_index(&path).unwrap();
        assert_eq!(back, vec![e]);
        assert_eq!(
            load_meta(&path).get("archive_size"),
            Some(&Value::from(0x10000))
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn coverage_counts_gaps_and_overlaps() {
        let mut a = Entry::new(0, 0x800, 0x1000, 0x1000, 0, 0, 0);
        a.archive = ARCHIVE_NAME.to_string();
        let mut b = Entry::new(1, 0x1000, 0x800, 0x800, 0, 0, 0);
        b.archive = ARCHIVE_NAME.to_string();
        let c = coverage(&[a, b], 0x10000);
        assert_eq!(c.covered, 0x1000);
        assert_eq!(c.overlaps, 1);
        assert_eq!(c.archive_size, 0x10000);
    }

    #[test]
    fn index_path_is_the_shipped_one_for_us() {
        let p = default_index_path();
        assert!(p.ends_with("GYQE01.json"));
    }

    #[test]
    fn the_shipped_index_loads() {
        let p = default_index_path();
        if p.exists() {
            let entries = load_index(&p).unwrap();
            assert!(entries.len() > 2000);
            assert_eq!(entries[0].id, 0);
        }
    }
}
