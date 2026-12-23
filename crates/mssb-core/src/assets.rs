//! `assets extract` and `assets pack`: the files inside ZZZZ.dat as loose
//! files under assets/, and back.
//!
//! ZZZZ.dat has no table of contents. Each file the game loads is described by
//! a 16-byte record in main.dol or a REL:
//!
//! ```text
//!     u16 pad; u8 repeat_bits; u8 lookback_bits;   // LZSS settings (0 = stored)
//!     u32 flags_size;   // 0x4 in bits 28-31 when compressed, then the decompressed size
//!     u32 offset;       // in ZZZZ.dat (or inside the ARAM chunk, see below)
//!     u32 disc_size;    // bytes in ZZZZ.dat
//! ```
//!
//! The manifest (config/<version>/assets.txt, which mssb-dtk owns and the
//! upstream sync brings in) lists those files. `extract` decompresses each into assets/ and records the
//! SHA-1 of the original contents. `pack` finds the files that differ from the
//! original, compresses them with their own LZSS settings, and places each one
//! in its old place when it fits or at the end of ZZZZ.dat when it doesn't. It
//! writes:
//!
//! * a patch for ZZZZ.dat (`build-disc --patch` applies it), and
//! * the records to rewrite (`pack --records` rewrites them in main.dol and
//!   the RELs before they are packed).
//!
//! Unchanged files keep their place and their original bytes, so with nothing
//! changed both outputs are empty and the disc is the original.
//!
//! The disc's other files (the banner, the streamed music) are copied into
//! assets/ under their disc names as well, and `pack` lists the changed ones
//! for `build-disc --file-list`.
//!
//! The game loads one stretch of ZZZZ.dat (the ARAM chunk) into ARAM whole, and
//! a table in main.dol gives offsets inside it. A file with such a record
//! (`rel` in the manifest) that doesn't fit its old place goes after the chunk's end,
//! which makes the chunk longer and moves the files that follow it (see
//! [`crate::aram`]).

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use anyhow::{bail, Context, Result};

use crate::added::{self, Added, Source};
use crate::disc::{open_image, sha1_hex, OrigDisc, OrigSource};
use crate::{aram, cancel, fst, lzss};

pub const ARCHIVE: &str = "ZZZZ.dat";
const SECTOR: u64 = 0x800;
const FLAG_COMPRESSED: u32 = 0x4000_0000;
const SIZE_MASK: u32 = 0x0FFF_FFFF;
const PATCH_MAGIC: &[u8; 8] = b"MSSBPAT1";

/// One file of the manifest.
#[derive(Clone, Debug)]
pub struct Asset {
    pub path: String,
    pub offset: u32,
    pub disc_size: u32,
    pub flags_size: u32,
    pub lookback: u32,
    pub repeat: u32,
    /// Bytes it may take at `offset`.
    pub slot: u32,
    /// A record gives its offset relative to the ARAM chunk.
    pub rel: bool,
}

impl Asset {
    pub fn compressed(&self) -> bool {
        self.flags_size & FLAG_COMPRESSED != 0
    }
    pub fn size(&self) -> usize {
        (self.flags_size & SIZE_MASK) as usize
    }
}

pub struct Manifest {
    pub aram_chunk: u32,
    pub assets: Vec<Asset>,
}

fn hex(s: &str) -> Result<u32> {
    let t = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or(s);
    u32::from_str_radix(t, 16).with_context(|| format!("not a hex number: {s:?}"))
}

pub fn load_manifest(path: &Path) -> Result<Manifest> {
    let text = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let mut aram_chunk = None;
    let mut assets = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let f: Vec<&str> = line.split_whitespace().collect();
        let ctx = || format!("{}:{}", path.display(), n + 1);
        if f[0] == "aram_chunk" && f.len() == 2 {
            aram_chunk = Some(hex(f[1]).with_context(ctx)?);
            continue;
        }
        // Columns after the eighth (such as the original file name) are notes.
        if f.len() < 8 {
            bail!("{}: expected at least 8 columns, got {}", ctx(), f.len());
        }
        assets.push(Asset {
            path: f[0].to_string(),
            offset: hex(f[1]).with_context(ctx)?,
            disc_size: hex(f[2]).with_context(ctx)?,
            flags_size: hex(f[3]).with_context(ctx)?,
            lookback: f[4].parse().with_context(ctx)?,
            repeat: f[5].parse().with_context(ctx)?,
            slot: hex(f[6]).with_context(ctx)?,
            rel: f[7] == "1",
        });
    }
    let aram_chunk =
        aram_chunk.with_context(|| format!("{}: no aram_chunk line", path.display()))?;
    Ok(Manifest { aram_chunk, assets })
}

/// Random access to one file of the original disc, in a disc image or an
/// extracted folder.
pub struct ArchiveReader {
    inner: Box<dyn ReadSeek>,
    /// Where the file starts in `inner`.
    base: u64,
    pub len: u64,
}

/// Files under files/ on the disc that `extract` copies as they are: all but
/// the two archives.
pub fn plain_disc_files(disc: &Path) -> Result<Vec<String>> {
    let orig = OrigDisc::open(disc)?;
    Ok(orig
        .files
        .iter()
        .map(|(_, p)| p.clone())
        .filter(|p| p != ARCHIVE && p != "aaaa.dat")
        .collect())
}

trait ReadSeek: Read + Seek {}
impl<T: Read + Seek> ReadSeek for T {}

impl ArchiveReader {
    pub fn open(disc: &Path) -> Result<Self> {
        Self::open_file(disc, ARCHIVE)
    }

    /// `name` is a path under files/ on the disc.
    pub fn open_file(disc: &Path, name: &str) -> Result<Self> {
        let orig = OrigDisc::open(disc)?;
        let (idx, _) = orig
            .files
            .iter()
            .find(|(_, p)| p == name)
            .with_context(|| format!("{} has no {name}", disc.display()))?;
        let fst::Kind::File { offset, size } = orig.entries[*idx].kind else {
            unreachable!()
        };
        Ok(match &orig.source {
            OrigSource::Dir(dir) => {
                let f = File::open(dir.join("files").join(name))?;
                ArchiveReader {
                    inner: Box::new(f),
                    base: 0,
                    len: size as u64,
                }
            }
            OrigSource::Image { path, .. } => {
                let (_disc, part) = open_image(path)?;
                ArchiveReader {
                    inner: Box::new(part),
                    base: offset as u64,
                    len: size as u64,
                }
            }
        })
    }

    pub fn read_all(&mut self) -> Result<Vec<u8>> {
        self.read(0, self.len as u32)
    }

    pub fn read(&mut self, offset: u32, len: u32) -> Result<Vec<u8>> {
        cancel::check()?;
        if offset as u64 + len as u64 > self.len {
            bail!("{len:#x} bytes at {offset:#x} run past the end of the file");
        }
        self.inner
            .seek(SeekFrom::Start(self.base + offset as u64))?;
        let mut v = vec![0u8; len as usize];
        self.inner
            .read_exact(&mut v)
            .with_context(|| format!("reading {ARCHIVE} at {offset:#x}"))?;
        Ok(v)
    }
}

/// The original contents of one asset.
fn original(arc: &mut ArchiveReader, a: &Asset) -> Result<Vec<u8>> {
    let raw = arc.read(a.offset, a.disc_size)?;
    if a.compressed() {
        lzss::decompress(&raw, a.lookback, a.repeat, a.size())
            .with_context(|| format!("decompressing {}", a.path))
    } else {
        Ok(raw[..a.size().min(raw.len())].to_vec())
    }
}

fn load_hashes(path: &Path) -> Result<HashMap<String, String>> {
    let text = fs::read_to_string(path).with_context(|| {
        format!(
            "reading {} (extract your disc image into the decomp folder first)",
            path.display()
        )
    })?;
    Ok(text
        .lines()
        .filter_map(|l| {
            l.split_once(' ')
                .map(|(h, p)| (p.to_string(), h.to_string()))
        })
        .collect())
}

/// Write `data` to `path` unless it already holds exactly that (keeps the
/// file's time stamp, so ninja's restat sees no change).
pub(crate) fn write_if_changed(path: &Path, data: &[u8]) -> Result<bool> {
    if fs::read(path).ok().as_deref() == Some(data) {
        return Ok(false);
    }
    if let Some(d) = path.parent() {
        fs::create_dir_all(d)?;
    }
    fs::write(path, data).with_context(|| format!("writing {}", path.display()))?;
    Ok(true)
}

/// Extract every manifest file into `out`, and write the original contents'
/// SHA-1s to `hashes`. A file already in `out` that differs from what the
/// last extraction wrote there (the old `hashes`) is someone's edit: it is
/// kept unless `overwrite` is set. Files the last extraction wrote at paths
/// the manifest no longer has (renamed upstream) are removed if unedited.
pub fn extract(
    disc: &Path,
    manifest: &Path,
    out: &Path,
    hashes: &Path,
    overwrite: bool,
) -> Result<()> {
    let m = load_manifest(manifest)?;
    let mut arc = ArchiveReader::open(disc)?;
    let previous = load_hashes(hashes).unwrap_or_default();
    let mut lines = String::new();
    let mut paths = std::collections::HashSet::new();
    let (mut written, mut kept, mut total) = (0, Vec::new(), 0);
    let mut put = |path: &str, data: Vec<u8>| -> Result<()> {
        cancel::check()?;
        total += 1;
        paths.insert(path.to_string());
        lines.push_str(&format!("{} {path}\n", sha1_hex(&data)));
        let dst = out.join(path);
        if dst.exists() && !overwrite {
            let cur = fs::read(&dst)?;
            if cur == data {
                return Ok(());
            }
            // Unedited since the last extraction: the name now means another file.
            let unedited = previous.get(path).is_some_and(|h| *h == sha1_hex(&cur));
            if !unedited {
                kept.push(path.to_string());
                return Ok(());
            }
        }
        if let Some(d) = dst.parent() {
            fs::create_dir_all(d)?;
        }
        fs::write(&dst, &data).with_context(|| format!("writing {}", dst.display()))?;
        written += 1;
        Ok(())
    };
    for a in &m.assets {
        put(&a.path, original(&mut arc, a)?)?;
    }
    for name in plain_disc_files(disc)? {
        if m.assets.iter().any(|a| a.path.eq_ignore_ascii_case(&name)) {
            bail!("{name} is both a disc file and an asset in the manifest");
        }
        put(&name, ArchiveReader::open_file(disc, &name)?.read_all()?)?;
    }
    // Files of the last extraction whose names are gone.
    let mut removed = 0;
    let mut stale = Vec::new();
    for (path, sha) in &previous {
        if paths.contains(path) {
            continue;
        }
        let f = out.join(path);
        match fs::read(&f) {
            Ok(cur) if sha1_hex(&cur) == *sha => {
                fs::remove_file(&f)?;
                removed += 1;
                let mut d = f.parent();
                while let Some(dir) = d {
                    if dir == out || fs::remove_dir(dir).is_err() {
                        break; // not empty
                    }
                    d = dir.parent();
                }
            }
            Ok(_) => stale.push(path.clone()),
            Err(_) => {}
        }
    }
    write_if_changed(hashes, lines.as_bytes())?;
    println!(
        "Extracted {written} of {total} assets into {}",
        out.display()
    );
    if removed > 0 {
        println!("Removed {removed} unedited assets whose names changed");
    }
    if !stale.is_empty() {
        println!("These edited assets have new names upstream; move your changes to the new file:");
        for p in &stale {
            println!("  {p}");
        }
    }
    if !kept.is_empty() {
        println!(
            "Kept {} edited assets (pass --overwrite to replace them):",
            kept.len()
        );
        for p in &kept {
            println!("  {p}");
        }
    }
    Ok(())
}

/// SHA-1s of the files under assets/, cached by size and time stamp so an
/// unchanged tree isn't read again.
struct HashCache {
    path: PathBuf,
    map: HashMap<String, (u64, u128, String)>,
    dirty: bool,
}

impl HashCache {
    fn load(path: PathBuf) -> Self {
        let mut map = HashMap::new();
        if let Ok(text) = fs::read_to_string(&path) {
            for l in text.lines() {
                let f: Vec<&str> = l.splitn(4, ' ').collect();
                if let [len, mtime, sha, p] = f[..] {
                    if let (Ok(len), Ok(mtime)) = (len.parse(), mtime.parse()) {
                        map.insert(p.to_string(), (len, mtime, sha.to_string()));
                    }
                }
            }
        }
        HashCache {
            path,
            map,
            dirty: false,
        }
    }

    fn sha1(&mut self, rel: &str, file: &Path) -> Result<String> {
        cancel::check()?;
        let md = fs::metadata(file).with_context(|| {
            format!(
                "{} is missing (extract your disc image into the decomp folder again)",
                file.display()
            )
        })?;
        let mtime = md
            .modified()?
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        if let Some((len, t, sha)) = self.map.get(rel) {
            if *len == md.len() && *t == mtime {
                return Ok(sha.clone());
            }
        }
        let sha = sha1_hex(&fs::read(file)?);
        self.map
            .insert(rel.to_string(), (md.len(), mtime, sha.clone()));
        self.dirty = true;
        Ok(sha)
    }

    fn save(&self) -> Result<()> {
        if !self.dirty {
            return Ok(());
        }
        let mut keys: Vec<_> = self.map.keys().collect();
        keys.sort();
        let mut s = String::new();
        for k in keys {
            let (len, t, sha) = &self.map[k];
            s.push_str(&format!("{len} {t} {sha} {k}\n"));
        }
        fs::write(&self.path, s).with_context(|| format!("writing {}", self.path.display()))
    }
}

fn align(v: u64, a: u64) -> u64 {
    v.div_ceil(a) * a
}

/// A record's last 12 bytes: flags_size, offset, disc_size.
fn triple(flags_size: u32, offset: u32, disc_size: u32) -> String {
    format!("{flags_size:08x} {offset:08x} {disc_size:08x}")
}

/// Write `out/zzzz.patch` and `out/records.txt` for the assets that differ
/// from the original, and `out/disc_files.txt` for the changed disc files.
/// Each is rewritten only when its contents change.
pub fn pack(disc: &Path, manifest: &Path, assets: &Path, hashes: &Path, out: &Path) -> Result<()> {
    pack_with(disc, manifest, assets, hashes, out, &[])
}

/// Checks the files a mod adds before anything is built: that they are there, and that none
/// is one of the game's own. Those the build makes are for [`check_built`], after it.
pub fn check_added(manifest: &Path, hashes: &Path, files: &[Added]) -> Result<()> {
    if files.is_empty() {
        return Ok(());
    }
    let m = load_manifest(manifest)?;
    let vanilla = load_hashes(hashes)?;
    for a in files {
        let shown = format!("{}/{}.toml", added::FOLDER, a.name);
        match &a.source {
            Source::Copy { path, pictures } => {
                if m.assets.iter().any(|x| &x.path == path) {
                    for (_, png) in pictures {
                        added::check_png(png).with_context(|| shown.clone())?;
                    }
                    continue;
                }
                if vanilla.contains_key(path) {
                    bail!("{shown}: {path} is a file of its own on the disc, which can't be copied yet");
                }
                bail!("{shown}: the game has no file {path}");
            }
            Source::Pictures { files, .. } => {
                for png in files {
                    added::check_png(png).with_context(|| shown.clone())?;
                }
            }
            Source::Sounds { files, .. } => {
                for wav in files {
                    added::check_sound(wav).with_context(|| shown.clone())?;
                }
            }
            Source::Built { .. } => {}
            Source::File { path, .. } | Source::Stream(path) => {
                let data = fs::read(path)
                    .with_context(|| format!("{shown}: can't read {}", path.display()))?;
                check_size(&shown, path, data.len() as u64)?;
                if matches!(a.source, Source::Stream(_)) {
                    added::check_stream(&data).with_context(|| shown.clone())?;
                }
                if let Some(own) = game_file(&vanilla, &data) {
                    if own.ends_with(".adp") {
                        bail!(
                            "{shown}: {} is the game's own {own}, which a mod shouldn't hold. \
                             C code can play it by that path",
                            path.display()
                        );
                    }
                    bail!(
                        "{shown}: {} is the game's own {own}. Write copy = \"{own}\" instead, \
                         so that the mod doesn't hold the game's data",
                        path.display()
                    );
                }
            }
        }
    }
    Ok(())
}

/// Checks the added files the build makes, once it has run. Such a file may be the same as one
/// of the game's: it is made from the user's own disc, and the mod doesn't hold it.
pub fn check_built(files: &[Added]) -> Result<()> {
    for a in files {
        let Some(path) = a.built() else { continue };
        let shown = format!("{}/{}.toml", added::FOLDER, a.name);
        match fs::metadata(path) {
            Ok(m) if m.is_file() => check_size(&shown, path, m.len())?,
            _ => bail!("{shown}: the build didn't make {}", path.display()),
        }
    }
    Ok(())
}

fn check_size(shown: &str, path: &Path, size: u64) -> Result<()> {
    if size == 0 {
        bail!("{shown}: {} is empty", path.display());
    }
    if size > u64::from(SIZE_MASK) {
        bail!("{shown}: {} is too large ({size} bytes)", path.display());
    }
    Ok(())
}

/// The game's file with exactly this content.
fn game_file<'a>(vanilla: &'a HashMap<String, String>, data: &[u8]) -> Option<&'a str> {
    let sha = sha1_hex(data);
    let same = vanilla.iter().filter(|(_, h)| **h == sha);
    same.map(|(p, _)| p.as_str()).min()
}

/// [`pack`], with the files a mod adds: they go after everything else in ZZZZ.dat, and their
/// records into `out` as [`added::read_records`] reads them.
pub fn pack_with(
    disc: &Path,
    manifest: &Path,
    assets: &Path,
    hashes: &Path,
    out: &Path,
    files: &[Added],
) -> Result<()> {
    let r = write_pack(disc, manifest, assets, hashes, out, files);
    if r.is_err() {
        // a build must not go on with what the last pack wrote
        for old in ["zzzz.patch", "records.txt"] {
            let _ = fs::remove_file(out.join(old));
        }
    }
    r
}

fn write_pack(
    disc: &Path,
    manifest: &Path,
    assets: &Path,
    hashes: &Path,
    out: &Path,
    files: &[Added],
) -> Result<()> {
    let m = load_manifest(manifest)?;
    let vanilla = load_hashes(hashes)?;
    fs::create_dir_all(out)?;
    let mut cache = HashCache::load(out.join("hash_cache.txt"));
    let mut changed = Vec::new();
    for a in &m.assets {
        let sha = cache.sha1(&a.path, &assets.join(&a.path))?;
        let orig = vanilla.get(&a.path).with_context(|| {
            format!(
                "{} has no hash for {}; extract the assets again",
                hashes.display(),
                a.path
            )
        })?;
        if &sha != orig {
            changed.push(a);
        }
    }
    // The disc's other files: in the hashes, not in the manifest.
    let mut file_list = String::new();
    let mut names: Vec<&String> = vanilla
        .keys()
        .filter(|p| !m.assets.iter().any(|a| &&a.path == p))
        .collect();
    names.sort();
    for name in names {
        let host = assets.join(name);
        if cache.sha1(name, &host)? != vanilla[name] {
            println!("  {name} (replaced)");
            let abs = fs::canonicalize(&host)?;
            let abs = abs.to_string_lossy();
            let abs = abs.strip_prefix(r"\\?\").unwrap_or(&abs);
            file_list.push_str(&format!("files/{name}={abs}\n"));
        }
    }
    write_if_changed(&out.join("disc_files.txt"), file_list.as_bytes())?;
    cache.save()?;

    // (offset in ZZZZ.dat, bytes)
    let mut patches: Vec<(u64, Vec<u8>)> = Vec::new();
    let mut records = String::new();
    let mut end = if changed.is_empty() && files.is_empty() {
        0
    } else {
        ArchiveReader::open(disc)?.len
    };
    // the chunk's end, and the files of it that are past that: (offset from it, size)
    let chunk_end = chunk_end(&m);
    let mut past: Vec<(u64, u64)> = Vec::new();
    // files after the chunk go last, when it is known how many have to make room
    changed.sort_by_key(|a| !a.rel);
    for a in &changed {
        cancel::check()?;
        let data = fs::read(assets.join(&a.path))?;
        if data.len() > SIZE_MASK as usize {
            bail!(
                "{} is too large ({} bytes; a record holds at most {})",
                a.path,
                data.len(),
                SIZE_MASK
            );
        }
        let (blob, disc_size, flags_size) = if a.compressed() {
            let mut z = lzss::compress_with(&data, a.lookback, a.repeat);
            z.resize(align(z.len() as u64, 32) as usize, 0);
            let n = z.len() as u32;
            (z, n, FLAG_COMPRESSED | data.len() as u32)
        } else {
            let n = data.len() as u32;
            let mut z = data.clone();
            z.resize(align(z.len() as u64, 32) as usize, 0);
            (z, n, data.len() as u32)
        };
        let evicted = !a.rel && in_the_way(a, chunk_end, grown(&past));
        let offset = if blob.len() as u64 <= a.slot as u64 && !evicted {
            a.offset as u64
        } else if a.rel {
            let len = blob.len() as u64;
            let Some(at) = aram::free_place(&past, len) else {
                bail!("{}: {}", a.path, aram::no_room(len));
            };
            past.push((at, len));
            chunk_end + at
        } else {
            let at = align(end, SECTOR);
            end = at + align(blob.len() as u64, SECTOR);
            at
        };
        if offset > u32::MAX as u64 {
            bail!("{ARCHIVE} would grow past 4 GiB");
        }
        let mut payload = blob;
        if offset as u32 == a.offset {
            // Clear what is left of the old file.
            let old = align(a.disc_size as u64, 32).min(a.slot as u64) as usize;
            if payload.len() < old {
                payload.resize(old, 0);
            }
        }
        let how = if offset as u32 == a.offset {
            "in place"
        } else {
            "appended"
        };
        println!("  {} ({how}, {} bytes)", a.path, payload.len());
        records.push_str(&format!(
            "{} {} {}\n",
            a.path,
            triple(a.flags_size, a.offset, a.disc_size),
            triple(flags_size, offset as u32, disc_size)
        ));
        if a.rel {
            let base = m.aram_chunk;
            records.push_str(&format!(
                "{} {} {}\n",
                a.path,
                triple(a.flags_size, a.offset - base, a.disc_size),
                triple(flags_size, offset as u32 - base, disc_size)
            ));
        }
        patches.push((offset, payload));
    }
    if !changed.is_empty() {
        println!("{} changed assets", changed.len());
    }
    let more = grown(&past);
    if more > 0 {
        let mut arc = ArchiveReader::open(disc)?;
        for a in &m.assets {
            if !in_the_way(a, chunk_end, more) || changed.iter().any(|c| c.path == a.path) {
                continue;
            }
            let at = align(end, SECTOR);
            end = at + align(a.disc_size as u64, SECTOR);
            if end > u32::MAX as u64 {
                bail!("{ARCHIVE} would grow past 4 GiB");
            }
            println!("  {} (moved, to make room for the ARAM chunk)", a.path);
            records.push_str(&format!(
                "{} {} {}\n",
                a.path,
                triple(a.flags_size, a.offset, a.disc_size),
                triple(a.flags_size, at as u32, a.disc_size)
            ));
            let mut data = arc.read(a.offset, a.disc_size)?;
            data.resize((end - at) as usize, 0);
            patches.push((at, data));
        }
        let was = chunk_end as u32 - m.aram_chunk;
        let now = was + more as u32;
        records.push_str(&format!(
            "{CHUNK} {} {}\n",
            triple(was, m.aram_chunk, was),
            triple(now, m.aram_chunk, now)
        ));
    }

    let mut added_records = added::Records::new();
    if !files.is_empty() {
        let mut arc = ArchiveReader::open(disc)?;
        // streamed music isn't in ZZZZ.dat
        for a in files.iter().filter(|a| a.stream().is_none()) {
            let of = match &a.source {
                Source::Copy { path, .. } => {
                    let o = m.assets.iter().find(|x| &x.path == path);
                    Some(o.with_context(|| format!("the game has no file {path}"))?)
                }
                _ => None,
            };
            let raw = match of {
                Some(o) => arc.read(o.offset, o.disc_size)?,
                None => Vec::new(),
            };
            let as_it_is =
                |s: &Source| matches!(s, Source::Copy { pictures, .. } if pictures.is_empty());
            let (mut blob, size, disc_size, lookback, repeat) = match of {
                Some(o) if as_it_is(&a.source) => {
                    (raw, o.flags_size, o.disc_size, o.lookback, o.repeat)
                }
                _ => {
                    let data = a.source.contents(|_| match of {
                        Some(o) if o.compressed() => {
                            lzss::decompress(&raw, o.lookback, o.repeat, o.size())
                        }
                        Some(o) => Ok(raw.get(..o.size()).unwrap_or(&raw).to_vec()),
                        None => Ok(Vec::new()),
                    });
                    let data =
                        data.with_context(|| format!("{}/{}.toml", added::FOLDER, a.name))?;
                    if data.len() > SIZE_MASK as usize {
                        bail!("{} is too large ({} bytes)", a.name, data.len());
                    }
                    let size = data.len() as u32;
                    let settings = match (&a.source, of) {
                        (_, Some(o)) => o.compressed().then_some((o.lookback, o.repeat)),
                        (
                            Source::File { compress, .. }
                            | Source::Built { compress, .. }
                            | Source::Pictures { compress, .. },
                            _,
                        ) => compress.then_some((added::LOOKBACK, added::REPEAT)),
                        _ => None,
                    };
                    match settings {
                        Some((look, rep)) => {
                            let mut z = lzss::compress_with(&data, look, rep);
                            z.resize(align(z.len() as u64, 32) as usize, 0);
                            let n = z.len() as u32;
                            (z, FLAG_COMPRESSED | size, n, look, rep)
                        }
                        None => (data, size, size, 0, 0),
                    }
                }
            };
            let at = align(end, SECTOR);
            end = at + align(blob.len() as u64, SECTOR);
            if end > u32::MAX as u64 {
                bail!("{ARCHIVE} would grow past 4 GiB");
            }
            println!("  {} (added, {} bytes)", a.name, blob.len());
            blob.resize((end - at) as usize, 0);
            patches.push((at, blob));
            let mut record = [0u8; 16];
            let words = [repeat << 8 | lookback, size, at as u32, disc_size];
            for (r, w) in record.chunks_mut(4).zip(words) {
                r.copy_from_slice(&w.to_be_bytes());
            }
            added_records.insert(a.name.clone(), record);
        }
    }
    added::save_records(out, &added_records)?;

    patches.sort_by_key(|p| p.0);
    let mut bin = Vec::new();
    bin.extend_from_slice(PATCH_MAGIC);
    bin.extend_from_slice(&(patches.len() as u32).to_be_bytes());
    for (off, data) in &patches {
        bin.extend_from_slice(&off.to_be_bytes());
        bin.extend_from_slice(&(data.len() as u64).to_be_bytes());
        bin.extend_from_slice(data);
    }
    write_if_changed(&out.join("zzzz.patch"), &bin)?;
    write_if_changed(&out.join("records.txt"), records.as_bytes())?;
    Ok(())
}

/// The name records.txt gives the record of the whole ARAM chunk.
pub const CHUNK: &str = "aram_chunk";

/// Where the ARAM chunk ends in ZZZZ.dat.
fn chunk_end(m: &Manifest) -> u64 {
    let ends = m.assets.iter().filter(|a| a.rel);
    ends.map(|a| a.offset as u64 + align(a.disc_size as u64, aram::ALIGN))
        .max()
        .unwrap_or(m.aram_chunk as u64)
}

/// How many bytes longer the chunk is with these files past its end.
fn grown(past: &[(u64, u64)]) -> u64 {
    let ends = past.iter().map(|(at, len)| align(at + len, aram::ALIGN));
    ends.max().unwrap_or(0)
}

/// Whether a file starts where the longer chunk goes.
fn in_the_way(a: &Asset, chunk_end: u64, more: u64) -> bool {
    !a.rel && (chunk_end..chunk_end + more).contains(&(a.offset as u64))
}

/// Read a patch written by `pack`: (offset, bytes), sorted, not overlapping.
pub fn read_patch(path: &Path) -> Result<Vec<(u64, Vec<u8>)>> {
    let d = fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    if d.len() < 12 || &d[..8] != PATCH_MAGIC {
        bail!(
            "{} is not a patch written by `mssbtool assets pack`",
            path.display()
        );
    }
    let n = u32::from_be_bytes(d[8..12].try_into().unwrap()) as usize;
    let mut out = Vec::new();
    let mut p = 12;
    for _ in 0..n {
        if p + 16 > d.len() {
            bail!("{}: truncated", path.display());
        }
        let off = u64::from_be_bytes(d[p..p + 8].try_into().unwrap());
        let len = u64::from_be_bytes(d[p + 8..p + 16].try_into().unwrap()) as usize;
        p += 16;
        if len > d.len() - p {
            bail!("{}: truncated", path.display());
        }
        out.push((off, d[p..p + len].to_vec()));
        p += len;
    }
    for w in out.windows(2) {
        if w[0].0 + w[0].1.len() as u64 > w[1].0 {
            bail!("{}: patches overlap at {:#x}", path.display(), w[1].0);
        }
    }
    Ok(out)
}

/// Per asset path, the (old, new) 12-byte record tails to rewrite.
pub type Records = BTreeMap<String, Vec<([u8; 12], [u8; 12])>>;

/// Records to rewrite, from `records.txt`: per asset, (old, new) 12-byte
/// tails of a record (flags_size, offset, disc_size).
pub fn read_records(path: &Path) -> Result<Records> {
    let text = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let mut out: BTreeMap<String, Vec<_>> = BTreeMap::new();
    for (n, line) in text.lines().enumerate() {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.is_empty() {
            continue;
        }
        if f.len() != 7 {
            bail!("{}:{}: expected 7 columns", path.display(), n + 1);
        }
        let mut old = [0u8; 12];
        let mut new = [0u8; 12];
        for i in 0..3 {
            old[i * 4..i * 4 + 4].copy_from_slice(&hex(f[1 + i])?.to_be_bytes());
            new[i * 4..i * 4 + 4].copy_from_slice(&hex(f[4 + i])?.to_be_bytes());
        }
        out.entry(f[0].to_string()).or_default().push((old, new));
    }
    Ok(out)
}

/// Rewrite records in a linked binary: each 4-aligned occurrence of an old
/// tail becomes the new one. Returns, per asset, how many were rewritten.
pub fn apply_records(bin: &mut [u8], records: &Records, counts: &mut BTreeMap<String, usize>) {
    for (path, pairs) in records {
        for (old, new) in pairs {
            let mut i = 0;
            while i + 12 <= bin.len() {
                if &bin[i..i + 12] == old {
                    bin[i..i + 12].copy_from_slice(new);
                    *counts.entry(path.clone()).or_default() += 1;
                    i += 12;
                } else {
                    i += 4;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_aligned_records_only() {
        let old: [u8; 12] = *b"\x40\x01\x00\x00\x06\xcf\xd0\x00\x00\x0c\x69\xa8";
        let new: [u8; 12] = *b"\x40\x02\x00\x00\x1a\xd3\x18\x00\x00\x10\xe2\x00";
        let mut bin = vec![0u8; 64];
        bin[4..16].copy_from_slice(&old); // a record's tail at +4: rewritten
        bin[34..46].copy_from_slice(&old); // not 4-aligned: left alone
        let mut records = BTreeMap::new();
        records.insert("a.dat".to_string(), vec![(old, new)]);
        let mut counts = BTreeMap::new();
        apply_records(&mut bin, &records, &mut counts);
        assert_eq!(&bin[4..16], &new);
        assert_eq!(&bin[34..46], &old);
        assert_eq!(counts["a.dat"], 1);
    }

    #[test]
    fn a_longer_chunk_moves_the_files_it_reaches() {
        let m = manifest(
            "aram_chunk 0x1000\naram/a 0x1000 0x50 0x40000100 11 4 0x60 1 -\n\
             aram/b 0x1060 0x21 0x40000100 11 4 0x7A0 1 -\n\
             c 0x1800 0x10 0x00000010 0 0 0x800 0 -\nd 0x2000 0x10 0x00000010 0 0 0x800 0 -\n",
        );
        let end = chunk_end(&m);
        assert_eq!(end, 0x10A0);
        let hit = |more| -> Vec<&str> {
            let hit = m.assets.iter().filter(|a| in_the_way(a, end, more));
            hit.map(|a| a.path.as_str()).collect()
        };
        assert_eq!(grown(&[(0, 0x100), (0x100, 0x21)]), 0x140);
        assert!(hit(0x760).is_empty());
        assert_eq!(hit(0x761), ["c"]);
        assert_eq!(hit(0x1000), ["c", "d"]);
    }

    fn manifest(text: &str) -> Manifest {
        let p = std::env::temp_dir().join(format!("mssbtool-chunk-{}.txt", std::process::id()));
        fs::write(&p, text).unwrap();
        let m = load_manifest(&p).unwrap();
        fs::remove_file(&p).unwrap();
        m
    }

    #[test]
    fn manifest_lines() {
        let dir = std::env::temp_dir().join(format!("mssbtool-manifest-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("assets.txt");
        fs::write(
            &p,
            "# comment\naram_chunk 0x1A15E800\naram/char/mario/model.dat 0x1A15E800 0x12DE4 0x4001E0CC 11 4 0x12E00 1 -\n",
        )
        .unwrap();
        let m = load_manifest(&p).unwrap();
        assert_eq!(m.aram_chunk, 0x1A15E800);
        let a = &m.assets[0];
        assert!(a.compressed() && a.rel);
        assert_eq!(
            (a.size(), a.lookback, a.repeat, a.slot),
            (0x1E0CC, 11, 4, 0x12E00)
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
