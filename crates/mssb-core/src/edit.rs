//! Port of zzzzdat/edit.py: writing assets back into an extracted game folder.
//!
//! Needs an extracted game folder holding ZZZZ.dat, aaaa.dat and sys/main.dol
//! (`python -m zzzzdat dump --only ZZZZ.dat,aaaa.dat` is enough).
//!
//! How a replacement works:
//! 1. The new bytes are LZSS-compressed with the entry's original parameters
//!    (or stored raw if the original was stored).
//! 2. If the result fits the entry's original 0x800-aligned span it is written
//!    in place; otherwise it is appended to the end of ZZZZ.dat.
//! 3. Every descriptor that references the entry is rewritten with the new size,
//!    offset and disc size: in main.dol directly; in a REL by decompressing it
//!    out of aaaa.dat, patching, recompressing and writing it back (it must still
//!    fit its slot).
//! 4. Before the first change to an entry its descriptors and data are saved
//!    under <files>/_mssb_editor_backup/ so `restore` can undo it, and an
//!    overrides file records the entry's new location for the index.
//!
//! Differences from the Python, all on paths Python does not reach in use:
//! a REL section lookup that fails reports the REL's file name (Python raised
//! `KeyError` there), and a journal written on Windows keeps LF line endings
//! (Python's text mode writes CRLF). The journal is read the same either way.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use serde::Serialize;
use serde_json::{json, Map, Value};

use crate::game::{Game, ARCHIVE_NAME};
use crate::index::{Entry, FLAG_COMPRESSED, REL_MODULES};
use crate::layout::{self, Layout};
use crate::lzss;

/// The folder under `files/` holding the editor's backups and journal.
pub const BACKUP_DIRNAME: &str = "_mssb_editor_backup";
/// The disc's sector size: appended data starts on a sector boundary.
pub const SECTOR: u64 = 0x800;
/// Files of this size and more get [`SPARE`] bytes after them when they move to the end
/// of the archive.
const SPARE_FROM: u64 = 1 << 20;
const SPARE: u64 = 512 * 1024;
/// The spacing of the files inside the ARAM chunk.
const ARAM_ALIGN: u64 = 32;
/// The order the RELs' descriptors sit in the DOL table.
const REL_ORDER: [&str; 3] = ["menus", "game", "debug"];
/// The descriptor writes of one module, in the order they were given.
type ModuleGroup = (String, Vec<(Ref, Vec<u8>)>);

/// The REL section numbers (`.text` is 1, and so on).
const REL_SECTION_INDEX: [(&str, usize); 6] = [
    (".text", 1),
    (".ctors", 2),
    (".dtors", 3),
    (".rodata", 4),
    (".data", 5),
    (".bss", 6),
];
/// The LZSS parameters of the RELs.
const REL_LOOKBACK_BITS: u32 = 0xB;
const REL_REPEAT_BITS: u32 = 4;
/// Python's `decompress_ex` default cap on the output size.
const MAX_OUT: usize = 1 << 28;
/// Python's `lzss.compress` pads its output to this many bytes.
const COMPRESS_ALIGN: usize = 32;

/// What Python raises as `EditError`: a message for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditError(pub String);

impl std::fmt::Display for EditError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for EditError {}

/// An `EditError` as an error result.
pub fn edit_error<T>(msg: impl Into<String>) -> Result<T> {
    Err(EditError(msg.into()).into())
}

/// True for the errors the editor raises on purpose: `EditError` and the project's `ProjectError`.
pub fn is_edit_error(e: &anyhow::Error) -> bool {
    e.downcast_ref::<EditError>().is_some()
        || e.downcast_ref::<crate::project::ProjectError>().is_some()
}

/// A descriptor's address: a record in main.dol (`module == "dol"`) or in a REL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ref {
    pub module: String,
    pub section: String,
    pub addr: u64,
}

impl Ref {
    /// Parses an index reference such as `game:.data:0x1f4 symbol+0x10`.
    ///
    /// `Ok(None)` for the scan and disc references, which no descriptor holds.
    /// An address that is not hex is an error (Python raises `ValueError`).
    pub fn parse(r: &str) -> Result<Option<Ref>> {
        let head = r.split(' ').next().unwrap_or("");
        let parts: Vec<&str> = head.split(':').collect();
        if parts.len() != 3 || parts[0] == "scan" || parts[0] == "disc" {
            return Ok(None);
        }
        let addr = parse_hex(parts[2])?;
        Ok(Some(Ref {
            module: parts[0].to_string(),
            section: parts[1].to_string(),
            addr,
        }))
    }

    /// Python's `str(r.__dict__)`: the key the journal stores a descriptor under.
    pub fn key(&self) -> String {
        format!(
            "{{'module': '{}', 'section': '{}', 'addr': {}}}",
            self.module, self.section, self.addr
        )
    }

    pub(crate) fn to_json(&self) -> Value {
        json!({"module": self.module, "section": self.section, "addr": self.addr})
    }

    pub(crate) fn from_json(v: &Value) -> Result<Ref> {
        let module = v.get("module").and_then(Value::as_str);
        let section = v.get("section").and_then(Value::as_str);
        let addr = v.get("addr").and_then(Value::as_u64);
        match (module, section, addr) {
            (Some(m), Some(s), Some(a)) => Ok(Ref {
                module: m.to_string(),
                section: s.to_string(),
                addr: a,
            }),
            _ => bail!("journal reference is malformed: {v}"),
        }
    }
}

/// What `Editor::replace` did. Field order is the order Python's dict has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReplaceResult {
    pub offset: u64,
    pub disc_size: u64,
    pub size: u64,
    pub in_place: bool,
    pub compressed: bool,
    pub descriptors: usize,
    /// The other files that changed with it, besides its copies.
    pub also: Vec<String>,
}

/// Python `int(s, 16)` for the forms the index writes: optional `0x`, hex digits.
pub(crate) fn parse_hex(s: &str) -> Result<u64> {
    let t = s.trim();
    let t = t
        .strip_prefix("0x")
        .or_else(|| t.strip_prefix("0X"))
        .unwrap_or(t);
    u64::from_str_radix(t, 16).map_err(|_| anyhow!("invalid literal for int() with base 16: {s:?}"))
}

/// Python's `json.dumps(obj, indent=1)`.
pub(crate) fn dump_indent1<T: Serialize>(v: &T) -> Result<String> {
    let mut buf = Vec::new();
    let fmt = serde_json::ser::PrettyFormatter::with_indent(b" ");
    let mut ser = serde_json::Serializer::with_formatter(&mut buf, fmt);
    v.serialize(&mut ser)?;
    Ok(String::from_utf8(buf)?)
}

/// Python's `bool(v)` for a JSON value.
fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

pub(crate) fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub(crate) fn unhex(s: &str) -> Result<Vec<u8>> {
    if !s.len().is_multiple_of(2) || !s.is_ascii() {
        bail!("not a hex string: {s:?}");
    }
    (0..s.len())
        .step_by(2)
        .map(|i| {
            u8::from_str_radix(&s[i..i + 2], 16).map_err(|_| anyhow!("not a hex string: {s:?}"))
        })
        .collect()
}

/// Bytes `[o, o + 16)` of `d`, short at the end (Python slicing).
pub(crate) fn slice16(d: &[u8], o: usize) -> Vec<u8> {
    let s = o.min(d.len());
    let e = o.saturating_add(16).min(d.len());
    d[s..e].to_vec()
}

/// Big-endian u32 at `o`, as the `u64` the callers use.
fn be32_at(d: &[u8], o: usize) -> Result<u64> {
    match d.get(o..o.saturating_add(4)) {
        Some(b) => Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as u64),
        None => bail!("read of 4 bytes at {o:#x} is past the end of the data"),
    }
}

/// Copies `rec` into `d` at `o`, as Python's slice assignment does for a same-length record.
pub(crate) fn put_at(d: &mut [u8], o: usize, rec: &[u8]) -> Result<()> {
    let end = o.saturating_add(rec.len());
    if end > d.len() {
        bail!(
            "write of {} bytes at {o:#x} is past the end of the data",
            rec.len()
        );
    }
    d[o..end].copy_from_slice(rec);
    Ok(())
}

/// Reads up to `len` bytes at `off` (short at the end of the file).
pub(crate) fn read_at(path: &Path, off: u64, len: usize) -> Result<Vec<u8>> {
    let mut f = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    f.seek(SeekFrom::Start(off))?;
    let mut buf = Vec::new();
    Read::take(&mut f, len as u64).read_to_end(&mut buf)?;
    Ok(buf)
}

/// Writes `data` at `off` of an existing file, without truncating it.
pub(crate) fn write_at(path: &Path, off: u64, data: &[u8]) -> Result<()> {
    let mut f = OpenOptions::new()
        .write(true)
        .open(path)
        .with_context(|| format!("opening {}", path.display()))?;
    f.seek(SeekFrom::Start(off))?;
    f.write_all(data)?;
    Ok(())
}

/// Writes a file through a temporary one beside it, so a write cut short leaves the old file.
pub(crate) fn write_whole(path: &Path, data: &[u8]) -> Result<()> {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".tmp");
    let tmp = path.with_file_name(name);
    fs::write(&tmp, data).with_context(|| format!("writing {}", tmp.display()))?;
    fs::rename(&tmp, path).with_context(|| format!("writing {}", path.display()))?;
    Ok(())
}

/// Where the editor's overrides file is, or `None` without an extracted folder.
pub fn overrides_path(game: &Game) -> Option<PathBuf> {
    game.files_dir
        .as_ref()
        .map(|d| d.join(BACKUP_DIRNAME).join("overrides.json"))
}

fn read_object(p: Option<PathBuf>) -> Result<Map<String, Value>> {
    let Some(p) = p.filter(|p| p.exists()) else {
        return Ok(Map::new());
    };
    let text = fs::read_to_string(&p).with_context(|| format!("reading {}", p.display()))?;
    match serde_json::from_str::<Value>(&text)? {
        Value::Object(m) => Ok(m),
        _ => bail!("{} does not hold a JSON object", p.display()),
    }
}

/// The editor's journal (backups, descriptors, clones) for `game`, or an empty map.
pub fn load_journal(game: &Game) -> Result<Map<String, Value>> {
    read_object(
        game.files_dir
            .as_ref()
            .map(|d| d.join(BACKUP_DIRNAME).join("journal.json")),
    )
}

/// The entry locations the editor recorded for the index, or an empty map.
pub fn load_overrides(game: &Game) -> Result<Map<String, Value>> {
    read_object(overrides_path(game))
}

/// The room a file has where it is. Files start on a sector, except those in the ARAM chunk,
/// which are packed 32 bytes apart: padding one to a sector would write over the next.
fn slot_span(disc_size: u64, in_aram: bool) -> u64 {
    let align = if in_aram { ARAM_ALIGN } else { SECTOR };
    disc_size.div_ceil(align) * align
}

/// The bytes a REL holds now, straight from an extracted folder's aaaa.dat. Its size on disc
/// comes from main.dol, because it changes when the editor packs the REL again.
pub(crate) fn current_rel(
    aaaa: &Path,
    dol: &[u8],
    layout: &Layout,
    module: &str,
) -> Result<Vec<u8>> {
    let (off, stock, size) = layout
        .rels
        .get(module)
        .copied()
        .ok_or_else(|| anyhow!("no REL named {module:?} in the layout"))?;
    let i = REL_ORDER
        .iter()
        .position(|m| *m == module)
        .ok_or_else(|| anyhow!("{module:?} is not in list"))?;
    let o = dol_offset_in(dol, layout.rel_table_va + i as u64 * 16)? as usize;
    let want = be32_at(dol, o + 12)?.max(stock) as usize;
    let comp = read_at(aaaa, off, want)?;
    let (rel, _) = lzss::decompress_ex(
        &comp,
        REL_LOOKBACK_BITS,
        REL_REPEAT_BITS,
        Some(size as usize),
        MAX_OUT,
        false,
    )?;
    Ok(rel)
}

/// The disc editor: patches ZZZZ.dat, aaaa.dat and main.dol in an extracted game folder.
pub struct Editor {
    pub(crate) game: Game,
    pub(crate) archive: PathBuf,
    pub(crate) aaaa: PathBuf,
    pub(crate) dol: PathBuf,
    pub(crate) backup_dir: PathBuf,
    pub(crate) journal_path: PathBuf,
    pub(crate) journal: Map<String, Value>,
    pub(crate) layout: Layout,
}

impl Editor {
    /// Opens the editor for an extracted game folder.
    ///
    /// Refuses a decomp folder (its code is built from C source), a view-only
    /// game, and a folder missing ZZZZ.dat, aaaa.dat or main.dol.
    pub fn new(game: &Game) -> Result<Editor> {
        if game.project() {
            return edit_error(
                "this change patches the game's code files, which a decomp folder builds from \
                 its C source: make it there (asset files themselves can be replaced here)",
            );
        }
        let files = match game.files_dir.as_ref() {
            Some(f) if game.writable() => f.clone(),
            _ => return edit_error("the game is view-only; extract it to a folder first"),
        };
        let archive = files.join(ARCHIVE_NAME);
        let aaaa = files.join("aaaa.dat");
        let dol = game.dol_path();
        let mut missing: Vec<&str> = Vec::new();
        if !archive.exists() {
            missing.push("ZZZZ.dat");
        }
        if !aaaa.exists() {
            missing.push("aaaa.dat");
        }
        if dol.is_none() {
            missing.push("sys/main.dol");
        }
        if !missing.is_empty() {
            return edit_error(format!(
                "editing needs {} in the game folder (use Prepare for editing on the Game page)",
                missing.join(", ")
            ));
        }
        let backup_dir = files.join(BACKUP_DIRNAME);
        fs::create_dir_all(&backup_dir)?;
        let journal_path = backup_dir.join("journal.json");
        let journal = read_object(Some(journal_path.clone()))?;
        Ok(Editor {
            game: game.clone(),
            archive,
            aaaa,
            dol: dol.unwrap_or_default(),
            backup_dir,
            journal_path,
            journal,
            layout: layout::current(),
        })
    }

    // ------------------------------------------------------------ helpers --

    /// Where this REL's descriptor sits in the DOL's aaaa.dat table.
    fn rel_va(&self, module: &str) -> Result<u64> {
        let i = REL_ORDER
            .iter()
            .position(|m| *m == module)
            .ok_or_else(|| anyhow!("{module:?} is not in list"))?;
        Ok(self.layout.rel_table_va + i as u64 * 16)
    }

    fn rel_entry(&self, module: &str) -> Result<(u64, u64, u64)> {
        self.layout
            .rels
            .get(module)
            .copied()
            .ok_or_else(|| anyhow!("no REL named {module:?} in the layout"))
    }

    pub(crate) fn read_dol(&self) -> Result<Vec<u8>> {
        fs::read(&self.dol).with_context(|| format!("reading {}", self.dol.display()))
    }

    fn rels_entry(&mut self) -> Result<&mut Map<String, Value>> {
        let v = self
            .journal
            .entry("_rels".to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        v.as_object_mut()
            .ok_or_else(|| anyhow!("journal _rels is not an object"))
    }

    pub(crate) fn save(&self) -> Result<()> {
        write_whole(&self.journal_path, dump_indent1(&self.journal)?.as_bytes())?;
        let mut ov = Map::new();
        for (k, v) in &self.journal {
            if k.starts_with('_') {
                continue;
            }
            if let Some(cur) = v.get("current").filter(|c| truthy(c)) {
                ov.insert(k.clone(), cur.clone());
            }
        }
        if let Some(p) = overrides_path(&self.game) {
            write_whole(&p, dump_indent1(&ov)?.as_bytes())?;
        }
        Ok(())
    }

    /// The REL's bytes, decompressed, and its offset in aaaa.dat.
    fn rel_bytes(&self, module: &str) -> Result<(Vec<u8>, u64)> {
        let (off, stock_cs, size) = self.rel_entry(module)?;
        // the current compressed size is in the DOL (it changes when we repack)
        let d = self.read_dol()?;
        let o = dol_offset_in(&d, self.rel_va(module)?)?;
        let stored = be32_at(&d, o as usize + 12)?;
        let cs = if stored == 0 { stock_cs } else { stored };
        let want = cs.max(stock_cs).min(self.rel_capacity(off)?) as usize;
        let comp = read_at(&self.aaaa, off, want)?;
        let (rel, _) = lzss::decompress_ex(
            &comp,
            REL_LOOKBACK_BITS,
            REL_REPEAT_BITS,
            Some(size as usize),
            MAX_OUT,
            false,
        )?;
        Ok((rel, off))
    }

    /// Offset of `addr` in a REL's section, after checking the `len` bytes there are inside it.
    pub(crate) fn rel_section_offset(
        rel: &[u8],
        module: &str,
        section: &str,
        addr: u64,
        len: usize,
    ) -> Result<usize> {
        let sec_off = be32_at(rel, 16)? as usize;
        let i = REL_SECTION_INDEX
            .iter()
            .find(|(name, _)| *name == section)
            .map(|(_, i)| *i)
            .ok_or_else(|| anyhow!("no REL section named {section:?}"))?;
        let base = sec_off + i * 8;
        let o = be32_at(rel, base)? & !3;
        let s = be32_at(rel, base + 4)?;
        if addr.saturating_add(len as u64) > s {
            let file = REL_MODULES
                .iter()
                .find(|(m, _)| *m == module)
                .map(|(_, f)| *f)
                .unwrap_or(module);
            return edit_error(format!("{section}+{addr:#x} is outside {file}"));
        }
        Ok((o + addr) as usize)
    }

    /// The 16 bytes a descriptor occupies now.
    pub(crate) fn read_descriptor(&self, r: &Ref) -> Result<Vec<u8>> {
        if r.module == "dol" {
            let d = self.read_dol()?;
            let o = dol_offset_in(&d, r.addr)? as usize;
            return Ok(slice16(&d, o));
        }
        let (rel, _) = self.rel_bytes(&r.module)?;
        let o = Self::rel_section_offset(&rel, &r.module, &r.section, r.addr, 16)?;
        Ok(slice16(&rel, o))
    }

    /// Writes many descriptors, repacking each REL once.
    pub(crate) fn write_descriptors(&mut self, writes: &[(Ref, Vec<u8>)]) -> Result<()> {
        // Group by module in first-seen order, as Python's dict does.
        let mut groups: Vec<ModuleGroup> = Vec::new();
        for (r, rec) in writes {
            match groups.iter_mut().find(|(m, _)| *m == r.module) {
                Some((_, items)) => items.push((r.clone(), rec.clone())),
                None => groups.push((r.module.clone(), vec![(r.clone(), rec.clone())])),
            }
        }
        for (module, items) in groups {
            if module == "dol" {
                let mut d = self.read_dol()?;
                for (r, rec) in &items {
                    let o = dol_offset_in(&d, r.addr)? as usize;
                    put_at(&mut d, o, rec)?;
                }
                fs::write(&self.dol, &d)?;
                continue;
            }
            self.backup_rel(&module)?;
            let (mut rel, off) = self.rel_bytes(&module)?;
            for (r, rec) in &items {
                let o = Self::rel_section_offset(&rel, &module, &r.section, r.addr, rec.len())?;
                put_at(&mut rel, o, rec)?;
            }
            let comp =
                lzss::compress_lazy(&rel, REL_LOOKBACK_BITS, REL_REPEAT_BITS, COMPRESS_ALIGN);
            let capacity = self.rel_capacity(off)?;
            if comp.len() as u64 > capacity {
                let file = REL_MODULES
                    .iter()
                    .find(|(m, _)| *m == module)
                    .map(|(_, f)| *f)
                    .unwrap_or(module.as_str());
                return edit_error(format!(
                    "{file} no longer fits its slot in aaaa.dat after patching ({} > {capacity} bytes)",
                    comp.len()
                ));
            }
            let mut padded = comp.clone();
            padded.resize(capacity as usize, 0);
            write_at(&self.aaaa, off, &padded)?;
            self.update_aaaa_descriptor(&module, off, comp.len() as u64)?;
        }
        Ok(())
    }

    /// Keeps the untouched aaaa.dat slot and DOL descriptor of a REL the first
    /// time it is repacked, so restoring the last edit makes both files exact.
    fn backup_rel(&mut self, module: &str) -> Result<()> {
        if self.rels_entry()?.contains_key(module) {
            return Ok(());
        }
        let (off, _, _) = self.rel_entry(module)?;
        let cap = self.rel_capacity(off)?;
        let slot = read_at(&self.aaaa, off, cap as usize)?;
        fs::write(self.backup_dir.join(format!("{module}.rel.slot")), &slot)?;
        let va = self.rel_va(module)?;
        let d = self.read_dol()?;
        let o = dol_offset_in(&d, va)? as usize;
        let desc = hex(&slice16(&d, o));
        self.rels_entry()?.insert(
            module.to_string(),
            json!({"offset": off, "descriptor": desc}),
        );
        Ok(())
    }

    /// No modified entry references this REL any more: put the stock slot back.
    pub(crate) fn maybe_unbackup_rel(&mut self, module: &str) -> Result<()> {
        let listed = self
            .journal
            .get("_rels")
            .and_then(Value::as_object)
            .is_some_and(|m| m.contains_key(module));
        if !listed {
            return Ok(());
        }
        let mut still = self
            .journal
            .iter()
            .filter(|(k, _)| !k.starts_with('_'))
            .any(|(_, v)| refs_name_module(v, module));
        if !still {
            still = self
                .journal
                .get("_clones")
                .and_then(Value::as_object)
                .is_some_and(|clones| {
                    clones.values().any(|c| {
                        ["copied", "shared"].iter().any(|k| {
                            c.get(*k).and_then(Value::as_array).is_some_and(|xs| {
                                xs.iter().any(|x| {
                                    x.get("module").and_then(Value::as_str) == Some(module)
                                })
                            })
                        })
                    })
                });
        }
        // a changed table of values in this REL would go with the stock slot too
        still = still
            || self
                .journal
                .get("_values")
                .and_then(Value::as_object)
                .is_some_and(|m| m.keys().any(|k| k.split(':').next() == Some(module)));
        still = still || crate::aram::uses_module(&self.journal, module);
        if still {
            return Ok(());
        }
        let info = self
            .rels_entry()?
            .shift_remove(module)
            .ok_or_else(|| anyhow!("no REL backup for {module:?}"))?;
        let off = info
            .get("offset")
            .and_then(Value::as_u64)
            .ok_or_else(|| anyhow!("REL backup for {module:?} has no offset"))?;
        let desc = unhex(info.get("descriptor").and_then(Value::as_str).unwrap_or(""))?;
        let slot_path = self.backup_dir.join(format!("{module}.rel.slot"));
        let slot = fs::read(&slot_path)?;
        write_at(&self.aaaa, off, &slot)?;
        let va = self.rel_va(module)?;
        let mut d = self.read_dol()?;
        let o = dol_offset_in(&d, va)? as usize;
        put_at(&mut d, o, &desc)?;
        fs::write(&self.dol, &d)?;
        match fs::remove_file(&slot_path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        Ok(())
    }

    /// A REL may grow into the padding up to the next entry in aaaa.dat.
    fn rel_capacity(&self, off: u64) -> Result<u64> {
        let mut starts: Vec<u64> = self.layout.rels.values().map(|v| v.0).collect();
        starts.sort_unstable();
        let nxt = match starts.into_iter().find(|&o2| o2 > off) {
            Some(o2) => o2,
            None => fs::metadata(&self.aaaa)?.len(),
        };
        Ok(nxt.saturating_sub(off))
    }

    /// The DOL's first descriptor table holds the RELs' (menus, game, debug).
    fn update_aaaa_descriptor(&self, module: &str, off: u64, new_cs: u64) -> Result<()> {
        let va = self.rel_va(module)?;
        let mut d = self.read_dol()?;
        let o = dol_offset_in(&d, va)? as usize;
        let params = be32_at(&d, o)?;
        let fs_word = be32_at(&d, o + 4)?;
        let doff = be32_at(&d, o + 8)?;
        if doff != off {
            return edit_error(format!(
                "unexpected aaaa.dat descriptor for {module}.rel at {va:#x}"
            ));
        }
        let cs = u32::try_from(new_cs).map_err(|_| anyhow!("argument out of range"))?;
        let mut rec = [0u8; 16];
        rec[0..4].copy_from_slice(&(params as u32).to_be_bytes());
        rec[4..8].copy_from_slice(&(fs_word as u32).to_be_bytes());
        rec[8..12].copy_from_slice(&(doff as u32).to_be_bytes());
        rec[12..16].copy_from_slice(&cs.to_be_bytes());
        put_at(&mut d, o, &rec)?;
        fs::write(&self.dol, &d)?;
        Ok(())
    }

    /// The 16-byte record for an entry's descriptor.
    fn record(
        &self,
        e: &Entry,
        r: &Ref,
        offset: u64,
        disc_size: u64,
        size: u64,
    ) -> Result<[u8; 16]> {
        let mut rel_base = 0u64;
        if r.module == "dol" {
            for (tva, count, base) in self.layout.relative_tables() {
                if tva <= r.addr && r.addr < tva + count * 16 {
                    rel_base = base;
                }
            }
        }
        let params = if e.compressed() {
            ((e.repeat_bits as u64) << 8) | e.lookback_bits as u64
        } else {
            0
        };
        let fs_word = if e.compressed() {
            ((FLAG_COMPRESSED as u64) << 28) | size
        } else {
            size
        };
        let third = offset
            .checked_sub(rel_base)
            .ok_or_else(|| anyhow!("argument out of range"))?;
        let word = |v: u64| u32::try_from(v).map_err(|_| anyhow!("argument out of range"));
        let mut out = [0u8; 16];
        out[0..4].copy_from_slice(&word(params)?.to_be_bytes());
        out[4..8].copy_from_slice(&word(fs_word)?.to_be_bytes());
        out[8..12].copy_from_slice(&word(third)?.to_be_bytes());
        out[12..16].copy_from_slice(&word(disc_size)?.to_be_bytes());
        Ok(out)
    }

    // -------------------------------------------------------------- edits --

    /// Where an earlier edit put the file at the end of the archive, when the new
    /// one fits there too, so that editing it again doesn't add another copy.
    fn place_after_edit(&self, key: &str, orig_off: u64, len: u64, end: u64) -> Option<u64> {
        // a clone can share the place
        let clones = self.journal.get("_clones").and_then(Value::as_object);
        if clones.is_some_and(|c| !c.is_empty()) {
            return None;
        }
        let now = self.journal.get(key)?.get("current")?;
        let offset = now.get("offset")?.as_u64()?;
        let room = now
            .get("room")
            .or_else(|| now.get("disc_size"))?
            .as_u64()?
            .div_ceil(SECTOR)
            * SECTOR;
        let fits = len <= room || offset + room >= end;
        (offset != orig_off && fits).then_some(offset)
    }

    /// The entry's file before the first edit, decompressed, or `None` when there is none.
    pub fn original(&self, e: &Entry) -> Result<Option<Vec<u8>>> {
        let Some(orig) = self
            .journal
            .get(&e.id.to_string())
            .and_then(|j| j.get("original"))
        else {
            return Ok(None);
        };
        let word = |k: &str| orig.get(k).and_then(Value::as_u64).unwrap_or(0) as usize;
        let mut data = fs::read(self.backup_dir.join(format!("{}.bin", e.id)))?;
        data.truncate(word("disc_size"));
        if e.compressed() {
            data = lzss::decompress(&data, e.lookback_bits, e.repeat_bits, word("size"))?;
        }
        Ok(Some(data))
    }

    /// Replaces an entry's data and repoints its descriptors. See the module docs.
    pub fn replace(&mut self, e: &mut Entry, new_data: &[u8]) -> Result<ReplaceResult> {
        if e.archive != ARCHIVE_NAME {
            return edit_error("only ZZZZ.dat entries can be replaced");
        }
        if new_data.is_empty() {
            return edit_error("the new file is empty");
        }
        let mut refs = Vec::new();
        for x in &e.refs {
            if let Some(r) = Ref::parse(x)? {
                refs.push(r);
            }
        }
        if refs.is_empty() {
            return edit_error(
                "this entry is not referenced by any descriptor, so it cannot be repointed; \
                 a replacement must be the same size to be written in place",
            );
        }
        let blob = if e.compressed() {
            lzss::compress_lazy(new_data, e.lookback_bits, e.repeat_bits, COMPRESS_ALIGN)
        } else {
            new_data.to_vec()
        };
        let in_aram = refs.iter().any(|r| {
            r.module == "dol"
                && self
                    .layout
                    .relative_tables()
                    .iter()
                    .any(|(tva, count, _)| *tva <= r.addr && r.addr < tva + count * 16)
        });
        let key = e.id.to_string();
        let journal_before = self.journal.get(&key).cloned();
        if journal_before.is_none() {
            // code that was added moves the records, and writing to the old place would
            // break whatever is there now
            let cloned = self.journal.get("_clones").and_then(Value::as_object);
            if cloned.is_none_or(|c| c.is_empty()) {
                let stock = |r| self.record(e, r, e.offset, e.disc_size, e.size);
                for r in &refs {
                    if self.read_descriptor(r).ok().as_deref() != Some(&stock(r)?[..]) {
                        return edit_error(
                            "this copy's code is not the original's, and the file's record isn't \
                             where the original has it, so the file can only be viewed. Change it in \
                             the decomp folder the copy was built from",
                        );
                    }
                }
            }
            // first edit: back up descriptors and the original bytes, with the room after
            // them, which a longer file in the same place writes over
            let span = slot_span(e.disc_size, in_aram);
            let orig_raw = read_at(&self.archive, e.offset, span as usize)?;
            fs::write(self.backup_dir.join(format!("{}.bin", e.id)), &orig_raw)?;
            let mut descs = Map::new();
            for r in &refs {
                descs.insert(r.key(), Value::String(hex(&self.read_descriptor(r)?)));
            }
            let entry = json!({
                "original": {"offset": e.offset, "disc_size": e.disc_size, "size": e.size},
                "descriptors": descs,
                "refs": refs.iter().map(Ref::to_json).collect::<Vec<Value>>(),
                "current": null,
            });
            self.journal.insert(key.clone(), entry);
        }
        let (orig_off, orig_disc) = {
            let orig = &self.journal[&key]["original"];
            (
                orig.get("offset").and_then(Value::as_u64).unwrap_or(0),
                orig.get("disc_size").and_then(Value::as_u64).unwrap_or(0),
            )
        };
        let blob_len = blob.len() as u64;
        let span = slot_span(orig_disc, in_aram);
        let (offset, payload) = if blob_len > span && in_aram {
            let offset = match self.place_past_chunk(&key, blob_len) {
                Ok(o) => o,
                Err(err) => {
                    if journal_before.is_none() {
                        self.journal.shift_remove(&key);
                    }
                    self.settle_chunk()?;
                    self.save()?;
                    return Err(err);
                }
            };
            let mut p = blob.clone();
            p.resize((blob_len.div_ceil(ARAM_ALIGN) * ARAM_ALIGN) as usize, 0);
            (offset, p)
        } else if blob_len <= span {
            let mut p = blob.clone();
            p.resize(span as usize, 0);
            (orig_off, p)
        } else {
            let end = fs::metadata(&self.archive)?.len();
            let offset = self
                .place_after_edit(&key, orig_off, blob_len, end)
                .unwrap_or(end.div_ceil(SECTOR) * SECTOR);
            // room to grow a little, so the next edit of a big file can go in the same place
            let spare = if blob_len >= SPARE_FROM { SPARE } else { 0 };
            let mut p = blob.clone();
            p.resize(((blob_len + spare).div_ceil(SECTOR) * SECTOR) as usize, 0);
            if offset < end {
                // the place an earlier edit made, which ends where another file may start
                let room = self.journal[&key]["current"]["room"].as_u64().unwrap_or(0);
                let fits = blob_len.max(room).div_ceil(SECTOR) * SECTOR;
                p.truncate(fits as usize);
            }
            (offset, p)
        };
        // what this write covers, to put back if it can't be finished
        let bytes_before = read_at(&self.archive, offset, payload.len())?;
        let mut writes = Vec::new();
        let mut records_before = Vec::new();
        for r in &refs {
            let rec = self.record(e, r, offset, blob_len, new_data.len() as u64)?;
            writes.push((r.clone(), rec.to_vec()));
            records_before.push((r.clone(), self.read_descriptor(r)?));
        }
        let mut current = json!({"offset": offset, "disc_size": blob_len, "size": new_data.len()});
        if offset != orig_off {
            current["room"] = json!(payload.len());
        }
        if let Some(Value::Object(entry)) = self.journal.get_mut(&key) {
            entry.insert("current".to_string(), current);
        }
        // the journal goes first, so the original is on record if the write is cut short
        self.save()?;
        let wrote = write_at(&self.archive, offset, &payload)
            .and_then(|()| self.write_descriptors(&writes));
        if let Err(err) = wrote {
            let undone = write_at(&self.archive, offset, &bytes_before)
                .and_then(|()| self.write_descriptors(&records_before));
            // while anything is half written the journal keeps the entry, so Restore can finish
            if undone.is_ok() {
                match journal_before {
                    Some(v) => self.journal.insert(key, v),
                    None => self.journal.shift_remove(&key),
                };
                for r in refs.iter().filter(|r| r.module != "dol") {
                    self.maybe_unbackup_rel(&r.module)?;
                }
                self.settle_chunk()?;
            }
            self.save()?;
            return Err(err);
        }
        // a REL packed for the first time has its backup on record now
        self.save()?;
        self.settle_chunk()?;
        e.offset = offset;
        e.disc_size = blob_len;
        e.size = new_data.len() as u64;
        Ok(ReplaceResult {
            offset,
            disc_size: blob_len,
            size: new_data.len() as u64,
            in_place: offset == orig_off,
            compressed: e.compressed(),
            descriptors: refs.len(),
            also: Vec::new(),
        })
    }

    /// Writes the bytes of a table of values and remembers the original ones. `now` is what
    /// the table holds at the moment; writing the original bytes back ends the change.
    pub fn write_values(&mut self, table: &Ref, now: &[u8], new: &[u8]) -> Result<()> {
        if now.len() != new.len() {
            bail!("a table of values can't change size");
        }
        let key = format!("{}:{}:{:#x}", table.module, table.section, table.addr);
        let values = self
            .journal
            .entry("_values".to_string())
            .or_insert_with(|| Value::Object(Map::new()))
            .as_object_mut()
            .ok_or_else(|| anyhow!("journal _values is not an object"))?;
        let original = values
            .entry(key.clone())
            .or_insert_with(|| Value::String(hex(now)))
            .as_str()
            .unwrap_or("")
            .to_string();
        // the journal goes first, so the original is on record if the write is cut short
        self.save()?;
        let wrote = self.write_descriptors(&[(table.clone(), new.to_vec())]);
        // nothing was written when this fails, so the table may still be the original
        let holds = if wrote.is_ok() { new } else { now };
        if original == hex(holds) {
            if let Some(m) = self
                .journal
                .get_mut("_values")
                .and_then(Value::as_object_mut)
            {
                m.shift_remove(&key);
                if m.is_empty() {
                    self.journal.shift_remove("_values");
                }
            }
            if table.module != "dol" {
                self.maybe_unbackup_rel(&table.module)?;
            }
        }
        self.save()?;
        wrote
    }

    /// Puts back an entry's original bytes and descriptors.
    pub fn restore(&mut self, e: &mut Entry) -> Result<()> {
        let key = e.id.to_string();
        let Some(entry) = self.journal.get(&key).cloned() else {
            return edit_error("nothing to restore for this entry");
        };
        let orig = &entry["original"];
        let orig_off = orig.get("offset").and_then(Value::as_u64).unwrap_or(0);
        let orig_disc = orig.get("disc_size").and_then(Value::as_u64).unwrap_or(0);
        let orig_size = orig.get("size").and_then(Value::as_u64).unwrap_or(0);
        let data = fs::read(self.backup_dir.join(format!("{}.bin", e.id)))?;
        write_at(&self.archive, orig_off, &data)?;
        let refs = entry
            .get("refs")
            .and_then(Value::as_array)
            .ok_or_else(|| anyhow!("journal entry {key} has no refs"))?
            .iter()
            .map(Ref::from_json)
            .collect::<Result<Vec<Ref>>>()?;
        let mut writes = Vec::new();
        for r in &refs {
            let k = r.key();
            let desc = entry
                .get("descriptors")
                .and_then(|d| d.get(k.as_str()))
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow!("journal entry {key} has no descriptor for {k}"))?;
            writes.push((r.clone(), unhex(desc)?));
        }
        self.write_descriptors(&writes)?;
        self.journal.shift_remove(&key);
        for r in &refs {
            if r.module != "dol" {
                self.maybe_unbackup_rel(&r.module)?;
            }
        }
        self.save()?;
        self.settle_chunk()?;
        e.offset = orig_off;
        e.disc_size = orig_disc;
        e.size = orig_size;
        Ok(())
    }

    /// The entries the editor has changed, in journal order.
    pub fn modified_ids(&self) -> Vec<u64> {
        self.journal
            .keys()
            .filter(|k| !k.starts_with('_'))
            .filter_map(|k| k.parse::<u64>().ok())
            .collect()
    }
}

/// True when a journal entry lists a reference into `module`.
fn refs_name_module(v: &Value, module: &str) -> bool {
    v.get("refs").and_then(Value::as_array).is_some_and(|refs| {
        refs.iter()
            .any(|r| r.get("module").and_then(Value::as_str) == Some(module))
    })
}

/// The file offset of `va` in main.dol, from its header's section table.
pub(crate) fn dol_offset_in(d: &[u8], va: u64) -> Result<u64> {
    for i in 0..18 {
        let o = be32_at(d, i * 4)?;
        let a = be32_at(d, 0x48 + i * 4)?;
        let s = be32_at(d, 0x90 + i * 4)?;
        if s != 0 && a <= va && va < a + s {
            return Ok(o + (va - a));
        }
    }
    edit_error(format!("address {va:#x} is not in main.dol"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chars;

    #[test]
    fn ref_parse_and_key() {
        let r = Ref::parse("game:.data:0x1f4 someSymbol+0x10")
            .unwrap()
            .unwrap();
        assert_eq!(r.module, "game");
        assert_eq!(r.section, ".data");
        assert_eq!(r.addr, 0x1f4);
        assert_eq!(
            r.key(),
            "{'module': 'game', 'section': '.data', 'addr': 500}"
        );
        assert!(Ref::parse("scan:AdGCForm").unwrap().is_none());
        assert!(Ref::parse("disc:x:1").unwrap().is_none());
        assert!(Ref::parse("dol:.data:zz sym").is_err());
        assert!(Ref::parse("no colons here").unwrap().is_none());
    }

    #[test]
    fn hex_helpers_match_python() {
        assert_eq!(parse_hex("0x800e8d28").unwrap(), 0x800e8d28);
        assert_eq!(parse_hex("800E8D28").unwrap(), 0x800e8d28);
        assert!(parse_hex("").is_err());
        assert_eq!(hex(&[0, 0xab]), "00ab");
        assert_eq!(unhex("00ab").unwrap(), vec![0, 0xab]);
        assert!(unhex("0").is_err());
        assert_eq!(slice16(&[1, 2, 3], 1), vec![2, 3]);
        assert_eq!(slice16(&[1, 2, 3], 9), Vec::<u8>::new());
    }

    #[test]
    fn a_file_in_the_aram_chunk_stops_at_the_next_one() {
        // Mario's model there, and where Luigi's starts
        assert_eq!(437643264 + slot_span(77284, true), 437720576);
        assert_eq!(slot_span(77284, false), 77824);
        assert_eq!(slot_span(64, true), 64);
    }

    #[test]
    fn dol_offset_maps_sections() {
        let mut d = vec![0u8; 0x100];
        // section 0: file offset 0x100, address 0x80000000, size 0x40
        d[0..4].copy_from_slice(&0x100u32.to_be_bytes());
        d[0x48..0x4C].copy_from_slice(&0x8000_0000u32.to_be_bytes());
        d[0x90..0x94].copy_from_slice(&0x40u32.to_be_bytes());
        assert_eq!(dol_offset_in(&d, 0x8000_0010).unwrap(), 0x110);
        assert!(dol_offset_in(&d, 0x8000_0040).is_err());
        assert!(dol_offset_in(&d[..0x20], 0x8000_0010).is_err());
    }

    #[test]
    fn json_dump_uses_one_space_indent() {
        let v = json!({"a": {"b": []}, "c": 1});
        assert_eq!(
            dump_indent1(&v).unwrap(),
            "{\n \"a\": {\n  \"b\": []\n },\n \"c\": 1\n}"
        );
    }

    #[test]
    fn aram_table_addresses_are_the_us_ones() {
        let _g = layout::test_lock();
        layout::use_layout(&layout::Layout::us());
        assert_eq!(chars::master_va(), 0x800EFD38);
        assert_eq!(layout::Layout::us().relative_tables()[0].2, 0x1A15E800);
    }
}
