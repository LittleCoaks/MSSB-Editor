//! `build-disc`: write a GameCube ISO or an extracted folder from a vanilla
//! disc (an extracted folder or a disc image) plus replacement files.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};

use crate::cancel;
use crate::disc::{OrigDisc, OrigSource};
use crate::fst::{self, Kind};
use crate::modtoml::Header;

pub const MAX_DISC_SIZE: u64 = 1_459_978_240;
pub const FILE_ALIGN: u64 = 0x8000;
const BOOT_SIZE: usize = 0x440;
const BI2_SIZE: usize = 0x2000;
const APPLOADER_AT: u64 = 0x2440;
const SYS_ALIGN: u64 = 0x100;

pub struct Options {
    /// Extracted vanilla folder or vanilla disc image.
    pub orig_dir: PathBuf,
    pub out: PathBuf,
    /// (disc path, host path)
    pub replacements: Vec<(String, PathBuf)>,
    /// Files the original disc doesn't have: (path below files/, host path). A new folder goes
    /// after everything else on the disc.
    pub added: Vec<(String, PathBuf)>,
    /// (disc path, patch file from `assets pack`)
    pub patches: Vec<(String, PathBuf)>,
    pub copy: bool,
    /// A game ID and title of its own, for a mod that asks for them.
    pub header: Option<Header>,
}

/// Read a `--file-list`: one `disc/path=host/path` per line.
pub fn read_file_list(path: &Path) -> Result<Vec<(String, PathBuf)>> {
    let text = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(parse_replacement)
        .collect()
}

/// Parse a `--file disc/path=host/path` argument.
pub fn parse_replacement(s: &str) -> Result<(String, PathBuf)> {
    let (disc, host) = s
        .split_once('=')
        .with_context(|| format!("--file expects <disc path>=<host path>, got {s:?}"))?;
    if disc.is_empty() || host.is_empty() {
        bail!("--file expects <disc path>=<host path>, got {s:?}");
    }
    Ok((disc.to_string(), PathBuf::from(host)))
}

fn align(v: u64, a: u64) -> u64 {
    v.div_ceil(a) * a
}

fn normalize(p: &str) -> String {
    p.replace('\\', "/").trim_start_matches('/').to_string()
}

/// Where one output file's bytes come from.
enum Data {
    /// A file on the host: a replacement, or a file of an extracted folder.
    Host(PathBuf),
    /// Read into memory (sys/ files of a disc image).
    Bytes(Vec<u8>),
    /// A region of the source image's data partition, at this offset.
    Image(u64),
    /// Another source with byte ranges overwritten or added past its end
    /// (offset, bytes; sorted, not overlapping). The gap between the base's
    /// end and an added range is zeros.
    Patched(Box<Src>, Vec<(u64, Vec<u8>)>),
}

struct Src {
    data: Data,
    len: u64,
    /// Unchanged from the vanilla disc (folder output links these when it can).
    vanilla: bool,
}

fn host(path: PathBuf, vanilla: bool) -> Result<Src> {
    let len = fs::metadata(&path)
        .with_context(|| format!("cannot read {}", path.display()))?
        .len();
    Ok(Src {
        data: Data::Host(path),
        len,
        vanilla,
    })
}

fn is_inside(p: &Path, dir: &Path) -> bool {
    fs::canonicalize(p).is_ok_and(|p| p.starts_with(dir))
}

impl Src {
    /// The file on this computer the bytes come from, if they do.
    fn host(&self) -> Option<&Path> {
        match &self.data {
            Data::Host(p) => Some(p),
            Data::Patched(s, _) => s.host(),
            _ => None,
        }
    }

    /// Copy `len` bytes from `start` of this source into `w`.
    fn copy_range(
        &self,
        w: &mut dyn Write,
        part: &mut Option<Box<dyn nod::PartitionBase>>,
        start: u64,
        len: u64,
    ) -> Result<()> {
        if start + len > self.len {
            bail!("internal error: reading past the end of a source file");
        }
        match &self.data {
            Data::Host(p) => {
                let mut f = File::open(p).with_context(|| format!("opening {}", p.display()))?;
                f.seek(SeekFrom::Start(start))?;
                let n = io::copy(&mut f.take(len), w)?;
                if n != len {
                    bail!("{} changed size while being read", p.display());
                }
            }
            Data::Bytes(b) => w.write_all(&b[start as usize..(start + len) as usize])?,
            Data::Image(off) => {
                let part = part
                    .as_mut()
                    .context("internal error: no disc image open")?;
                part.seek(SeekFrom::Start(off + start))?;
                let n = io::copy(&mut (&mut **part).take(len), w)
                    .context("reading from the disc image")?;
                if n != len {
                    bail!("the disc image ended early");
                }
            }
            Data::Patched(..) => bail!("internal error: nested patches"),
        }
        Ok(())
    }

    /// Copy this source into `w`. `part` is the image's partition, if any.
    fn copy_to(
        &self,
        w: &mut dyn Write,
        part: &mut Option<Box<dyn nod::PartitionBase>>,
    ) -> Result<u64> {
        let n = match &self.data {
            Data::Patched(base, patches) => {
                let mut pos = 0u64;
                for (off, bytes) in patches {
                    if *off > pos {
                        let from_base = base.len.saturating_sub(pos).min(off - pos);
                        if from_base > 0 {
                            base.copy_range(w, part, pos, from_base)?;
                        }
                        io::copy(&mut io::repeat(0).take(off - pos - from_base), w)?;
                    }
                    w.write_all(bytes)?;
                    pos = off + bytes.len() as u64;
                }
                if pos < base.len {
                    base.copy_range(w, part, pos, base.len - pos)?;
                    pos = base.len;
                }
                pos
            }
            Data::Host(p) => {
                let mut f = File::open(p).with_context(|| format!("opening {}", p.display()))?;
                io::copy(&mut f, w)?
            }
            Data::Bytes(b) => {
                w.write_all(b)?;
                b.len() as u64
            }
            Data::Image(off) => {
                let part = part
                    .as_mut()
                    .context("internal error: no disc image open")?;
                part.seek(SeekFrom::Start(*off))?;
                io::copy(&mut (&mut **part).take(self.len), w)
                    .context("reading from the disc image")?
            }
        };
        if n != self.len {
            bail!(
                "a source file changed size while being read ({n} bytes, expected {})",
                self.len
            );
        }
        Ok(n)
    }

    fn read_all(&self, part: &mut Option<Box<dyn nod::PartitionBase>>) -> Result<Vec<u8>> {
        let mut v = Vec::with_capacity(self.len as usize);
        self.copy_to(&mut v, part)?;
        Ok(v)
    }
}

/// Everything decided about the output, independent of format.
struct Plan {
    boot: Vec<u8>,
    bi2: Src,
    apploader: Src,
    dol: Src,
    fst: Vec<u8>,
    dol_off: u64,
    fst_off: u64,
    /// (disc path, source, offset)
    files: Vec<(String, Src, u64)>,
    end: u64,
    orig: OrigDisc,
}

fn plan(o: &Options) -> Result<Plan> {
    let orig = OrigDisc::open(&o.orig_dir)?;
    // Which disc paths may be replaced.
    let mut repl: BTreeMap<String, PathBuf> = BTreeMap::new();
    for (disc_path, host) in &o.replacements {
        let key = normalize(disc_path);
        let known_sys = [
            "sys/boot.bin",
            "sys/bi2.bin",
            "sys/apploader.img",
            "sys/main.dol",
        ];
        let ok = known_sys.contains(&key.as_str())
            || key
                .strip_prefix("files/")
                .is_some_and(|f| orig.files.iter().any(|(_, p)| p == f));
        if !ok {
            if key == "sys/fst.bin" {
                bail!("sys/fst.bin cannot be replaced: it is regenerated");
            }
            bail!("--file {disc_path}: not a file on the disc");
        }
        if repl.insert(key.clone(), host.clone()).is_some() {
            bail!("--file {disc_path} given more than once");
        }
    }
    // A sys/ file: the replacement, else the vanilla disc's.
    let pick = |key: &str| -> Result<Src> {
        if let Some(h) = repl.get(key) {
            return host(h.clone(), false);
        }
        match &orig.source {
            OrigSource::Dir(dir) => host(dir.join(key), true),
            OrigSource::Image {
                boot,
                bi2,
                apploader,
                dol,
                ..
            } => {
                let b = match key {
                    "sys/boot.bin" => boot,
                    "sys/bi2.bin" => bi2,
                    "sys/apploader.img" => apploader,
                    "sys/main.dol" => dol,
                    _ => unreachable!(),
                };
                Ok(Src {
                    len: b.len() as u64,
                    data: Data::Bytes(b.clone()),
                    vanilla: true,
                })
            }
        }
    };

    let mut boot = pick("sys/boot.bin")?
        .read_all(&mut None)
        .context("reading boot.bin")?;
    if boot.len() != BOOT_SIZE {
        bail!("boot.bin is {} bytes, expected {BOOT_SIZE}", boot.len());
    }
    if let Some(h) = &o.header {
        h.apply(&mut boot);
    }
    let bi2 = pick("sys/bi2.bin")?;
    if bi2.len != BI2_SIZE as u64 {
        bail!("bi2.bin is {} bytes, expected {BI2_SIZE}", bi2.len);
    }
    let apploader = pick("sys/apploader.img")?;
    let dol = pick("sys/main.dol")?;

    let mut patches: BTreeMap<String, Vec<(u64, Vec<u8>)>> = BTreeMap::new();
    for (disc_path, patch) in &o.patches {
        let key = normalize(disc_path);
        if !key
            .strip_prefix("files/")
            .is_some_and(|f| orig.files.iter().any(|(_, p)| p == f))
        {
            bail!("--patch {disc_path}: not a file on the disc");
        }
        let p = crate::assets::read_patch(patch)?;
        if !p.is_empty() && patches.insert(key, p).is_some() {
            bail!("--patch {disc_path} given more than once");
        }
    }

    let mut entries = orig.entries.clone();
    let mut files = Vec::new();
    for (idx, path) in &orig.files {
        let key = format!("files/{path}");
        let s = match (repl.get(&key), &orig.source) {
            (Some(h), _) => host(h.clone(), false)?,
            (None, OrigSource::Dir(dir)) => host(dir.join(&key), true).with_context(|| {
                format!(
                    "{key} is on the disc's FST but missing from {}",
                    dir.display()
                )
            })?,
            (None, OrigSource::Image { .. }) => {
                let Kind::File { offset, size } = orig.entries[*idx].kind else {
                    unreachable!()
                };
                Src {
                    data: Data::Image(offset as u64),
                    len: size as u64,
                    vanilla: true,
                }
            }
        };
        if s.len > u32::MAX as u64 {
            bail!("{path} is too large for a GameCube disc");
        }
        let s = match patches.remove(&key) {
            Some(p) => {
                let end = p.last().map_or(0, |(off, b)| off + b.len() as u64);
                Src {
                    len: s.len.max(end),
                    data: Data::Patched(Box::new(s), p),
                    vanilla: false,
                }
            }
            None => s,
        };
        files.push((*idx, path.clone(), s));
    }
    // new folders at the end, so the game's own files keep their numbers
    let (own, new): (Vec<_>, Vec<_>) = o
        .added
        .iter()
        .map(|(p, h)| (normalize(p), h.clone()))
        .partition(|(p, _)| fst::has_folder_of(&entries, p));
    for (path, h) in own {
        let at = fst::insert(&mut entries, &path)?;
        for f in files.iter_mut().filter(|f| f.0 >= at) {
            f.0 += 1;
        }
        files.push((at, path, host(h, false)?));
    }
    let names: Vec<String> = new.iter().map(|(p, _)| p.clone()).collect();
    for (idx, i) in fst::append(&mut entries, &names)? {
        files.push((idx, names[i].clone(), host(new[i].1.clone(), false)?));
    }

    // Layout: boot, bi2, apploader, dol, fst, then files.
    let dol_off = align(APPLOADER_AT + apploader.len, SYS_ALIGN);
    let fst_off = align(dol_off + dol.len, SYS_ALIGN);
    let fst_len = fst::build(&entries).len() as u64; // size does not depend on offsets
    let mut pos = align(fst_off + fst_len, FILE_ALIGN);
    let mut placed = Vec::new();
    let mut end = fst_off + fst_len;
    for (idx, path, s) in files {
        if pos + s.len > u32::MAX as u64 {
            bail!("disc layout exceeds 4 GiB");
        }
        entries[idx].kind = Kind::File {
            offset: pos as u32,
            size: s.len as u32,
        };
        end = pos + s.len;
        let next = align(pos + s.len, FILE_ALIGN);
        placed.push((path, s, pos));
        pos = next;
    }
    if end > MAX_DISC_SIZE {
        bail!("the disc would be {end} bytes, over the GameCube limit of {MAX_DISC_SIZE}");
    }
    let fst = fst::build(&entries);
    debug_assert_eq!(fst.len() as u64, fst_len);

    boot[0x420..0x424].copy_from_slice(&(dol_off as u32).to_be_bytes());
    boot[0x424..0x428].copy_from_slice(&(fst_off as u32).to_be_bytes());
    boot[0x428..0x42C].copy_from_slice(&(fst_len as u32).to_be_bytes());
    boot[0x42C..0x430].copy_from_slice(&(fst_len as u32).to_be_bytes());
    Ok(Plan {
        boot,
        bi2,
        apploader,
        dol,
        fst,
        dol_off,
        fst_off,
        files: placed,
        end,
        orig,
    })
}

/// Counts what is written to a file, and stops with the job ([`cancel`]).
struct Watched<'a> {
    file: File,
    done: u64,
    total: u64,
    progress: &'a mut dyn FnMut(u64, u64),
}

impl Write for Watched<'_> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        cancel::check().map_err(io::Error::other)?;
        let n = self.file.write(b)?;
        self.done += n as u64;
        (self.progress)(self.done, self.total);
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

struct IsoWriter<'a> {
    w: BufWriter<Watched<'a>>,
    pos: u64,
    part: Option<Box<dyn nod::PartitionBase>>,
}

impl IsoWriter<'_> {
    fn pad_to(&mut self, target: u64) -> Result<()> {
        if target < self.pos {
            bail!(
                "internal error: layout overlap at {:#x} < {:#x}",
                target,
                self.pos
            );
        }
        let zeros = [0u8; 0x10000];
        while self.pos < target {
            let n = (target - self.pos).min(zeros.len() as u64) as usize;
            self.w.write_all(&zeros[..n])?;
            self.pos += n as u64;
        }
        Ok(())
    }
    fn put_bytes(&mut self, at: u64, b: &[u8]) -> Result<()> {
        self.pad_to(at)?;
        self.w.write_all(b)?;
        self.pos += b.len() as u64;
        Ok(())
    }
    fn put_file(&mut self, at: u64, s: &Src) -> Result<()> {
        self.pad_to(at)?;
        self.pos += s.copy_to(&mut self.w, &mut self.part)?;
        Ok(())
    }
}

fn write_iso(p: &Plan, out: &Path, progress: &mut dyn FnMut(u64, u64)) -> Result<()> {
    if let Some(d) = out.parent() {
        if !d.as_os_str().is_empty() {
            fs::create_dir_all(d)?;
        }
    }
    let _ = fs::remove_file(out);
    let file = File::create(out).with_context(|| format!("creating {}", out.display()))?;
    let file = Watched {
        file,
        done: 0,
        total: p.end,
        progress,
    };
    let mut w = IsoWriter {
        w: BufWriter::with_capacity(1 << 20, file),
        pos: 0,
        part: p.orig.partition()?,
    };
    w.put_bytes(0, &p.boot)?;
    w.put_file(BOOT_SIZE as u64, &p.bi2)?;
    w.put_file(APPLOADER_AT, &p.apploader)?;
    w.put_file(p.dol_off, &p.dol)?;
    w.put_bytes(p.fst_off, &p.fst)?;
    for (_, s, off) in &p.files {
        w.put_file(*off, s)?;
    }
    w.w.flush()?;
    debug_assert_eq!(w.pos, p.end);
    Ok(())
}

fn link_or_copy(src: &Path, dst: &Path, copy: bool) -> Result<()> {
    #[cfg(unix)]
    if !copy {
        return std::os::unix::fs::symlink(src, dst)
            .with_context(|| format!("linking {}", dst.display()));
    }
    // Elsewhere (Windows), a hard link costs nothing and needs no admin rights.
    // It fails across volumes, so fall back to a copy.
    #[cfg(not(unix))]
    if !copy && fs::hard_link(src, dst).is_ok() {
        return Ok(());
    }
    let _ = copy;
    fs::copy(src, dst)
        .with_context(|| format!("copying {} to {}", src.display(), dst.display()))?;
    Ok(())
}

fn write_folder(p: &Plan, o: &Options) -> Result<()> {
    let out = &o.out;
    let orig_dir = match &p.orig.source {
        OrigSource::Dir(d) => Some(d.clone()),
        OrigSource::Image { .. } => None,
    };
    if let (Ok(c), Some(orig_dir)) = (fs::canonicalize(out), &orig_dir) {
        if &c == orig_dir || orig_dir.starts_with(&c) {
            bail!(
                "refusing to replace {}: it is (or contains) the original disc folder",
                out.display()
            );
        }
    }
    // the folder is replaced, so nothing that goes into it may come from it
    if let Ok(c) = fs::canonicalize(out) {
        let srcs = p.files.iter().map(|(_, s, _)| s);
        for s in srcs.chain([&p.bi2, &p.apploader, &p.dol]) {
            if let Some(src) = s.host().filter(|s| is_inside(s, &c)) {
                bail!(
                    "{} is in the output folder, which is replaced: keep it somewhere else",
                    src.display()
                );
            }
        }
    }
    match fs::symlink_metadata(out) {
        Ok(m) if m.is_dir() => fs::remove_dir_all(out)?,
        Ok(_) => fs::remove_file(out)?,
        Err(_) => {}
    }
    let mut part = p.orig.partition()?;
    // Vanilla files of a folder source are linked; everything else is written.
    let mut put = |s: &Src, dst: &Path| -> Result<()> {
        if let (true, Data::Host(src)) = (s.vanilla, &s.data) {
            return link_or_copy(&abspath(src)?, dst, o.copy);
        }
        let mut f = BufWriter::new(
            File::create(dst).with_context(|| format!("creating {}", dst.display()))?,
        );
        s.copy_to(&mut f, &mut part)?;
        f.flush()?;
        Ok(())
    };
    let sys = out.join("sys");
    fs::create_dir_all(&sys)?;
    fs::write(sys.join("boot.bin"), &p.boot)?;
    fs::write(sys.join("fst.bin"), &p.fst)?;
    for (name, s) in [
        ("bi2.bin", &p.bi2),
        ("apploader.img", &p.apploader),
        ("main.dol", &p.dol),
    ] {
        put(s, &sys.join(name))?;
    }
    for (path, s, _) in &p.files {
        let dst = out.join("files").join(path);
        fs::create_dir_all(dst.parent().unwrap())?;
        put(s, &dst)?;
    }
    println!("Wrote {} ({} files)", out.display(), p.files.len());
    Ok(())
}

fn abspath(p: &Path) -> Result<PathBuf> {
    Ok(if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir()?.join(p)
    })
}

pub fn build_disc(o: &Options) -> Result<()> {
    let mut size = 0;
    build_disc_with(o, &mut |done, _| size = done)?;
    if size > 0 {
        println!("Wrote {} ({size} bytes)", o.out.display());
    }
    Ok(())
}

/// [`build_disc`], where `progress` gets the bytes of an ISO written so far and their total.
pub fn build_disc_with(o: &Options, progress: &mut dyn FnMut(u64, u64)) -> Result<()> {
    let p = plan(o)?;
    let is_iso = o
        .out
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("iso"));
    if is_iso {
        write_iso(&p, &o.out, progress)
    } else {
        write_folder(&p, o)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patches_past_the_end_have_zeros_between_them() {
        let base = Src {
            data: Data::Bytes(b"abcd".to_vec()),
            len: 4,
            vanilla: true,
        };
        let src = Src {
            data: Data::Patched(
                Box::new(base),
                vec![(1, b"X".to_vec()), (6, b"Y".to_vec()), (9, b"Z".to_vec())],
            ),
            len: 10,
            vanilla: false,
        };
        let mut out = Vec::new();
        assert_eq!(src.copy_to(&mut out, &mut None).unwrap(), 10);
        assert_eq!(out, b"aXcd\0\0Y\0\0Z");
    }
}
