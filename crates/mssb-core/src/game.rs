//! Port of zzzzdat/disc.py: where the game is, and how to read ZZZZ.dat and the
//! disc files from it.
//!
//! The user picks ONE thing, saved as "game" in config.json next to the program:
//! a disc image (any format nod opens: .iso, .gcm, .ciso, .rvz, .wia, .gcz,
//! .wbfs) or an extracted game folder. Everything else is derived from that by
//! [`Game::detect`]:
//!
//! * `iso`: the image (read-only source of every file)
//! * `files_dir`: the extracted `files/` root (writable; holds snd/, aaaa.dat, ...)
//! * `sys_dir`: the folder with main.dol
//! * `layout`: `iso`, `dolphin` (files/ + sys/), `gcr` (root with &&systemdata),
//!   or `decomp` (a decomp folder)
//!
//! An ISO can be paired with an extracted folder (`files` in config.json, set by
//! the dump) so viewing reads the image while editing writes the folder.
//!
//! The game is resolved in this order: the `MSSB_GAME` environment variable (so
//! a script or a test run can point at a build without touching the setting),
//! then config.json, then the decomp repo's `orig/GYQE01` (a sibling
//! "MSSB Decomp" folder, `MSSB_DECOMP`, or `decomp_path.txt`) for developers.
//!
//! Deliberate differences from Python:
//!
//! * Any format nod opens is accepted, not only `.iso`/`.gcm`. Compressed images
//!   are read through nod, so [`Game::file`] returns `None` for them (their
//!   files have no plain byte range), while [`Game::read_file`],
//!   [`Game::read_at`] and [`Game::list_files`] still work.
//! * Reads never leave a file open past the call, and an I/O error gives `None`
//!   from the `Option`-returning readers (Python raised).
//! * [`Game::list_files`] returns a `BTreeMap` (sorted keys), not a dict.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{Map, Value};

use crate::cancel;
use crate::config::{self, files_setting, game_setting, load_config, resolve_path, save_config};
use crate::decomp;
use crate::disc;
use crate::versions::{self, Version, HEADER_LEN};

/// The build the game code and the decomp are for (the US retail build).
pub const GAME_ID: &str = versions::US_KEY;
/// The archive holding the game's assets.
pub const ARCHIVE_NAME: &str = "ZZZZ.dat";
/// Image file extensions the program looks for beside a folder and in a decomp folder's config.
pub const IMAGE_SUFFIXES: [&str; 7] = ["iso", "gcm", "ciso", "gcz", "wbfs", "rvz", "wia"];
/// Largest file system table accepted from a plain image (Python's 64 MiB cap).
const FST_MAX: u64 = 64 << 20;
/// The GameCube magic word, at 0x1C of every plain (uncompressed) image.
const GC_MAGIC: [u8; 4] = [0xC2, 0x33, 0x9F, 0x3D];
/// Bytes copied per read when dumping an image.
const COPY_CHUNK: usize = 8 << 20;

/// The layout of what the user pointed at. `Unset` is "none" in Python.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// Nothing usable is selected.
    Unset,
    /// A disc image.
    Iso,
    /// An extracted Dolphin dump: `files/` and `sys/`.
    Dolphin,
    /// A bare root holding the game's files (`&&systemdata` or `ZZZZ.dat`).
    Gcr,
    /// A decomp folder.
    Decomp,
}

impl Layout {
    /// The name Python writes into describe() and the UI: "iso", "dolphin", "gcr", "decomp" or "none".
    pub fn as_str(self) -> &'static str {
        match self {
            Layout::Unset => "none",
            Layout::Iso => "iso",
            Layout::Dolphin => "dolphin",
            Layout::Gcr => "gcr",
            Layout::Decomp => "decomp",
        }
    }
}

/// Where ZZZZ.dat's bytes come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveSource {
    /// A file on disk (an extracted ZZZZ.dat).
    File,
    /// Inside a disc image.
    Iso,
}

impl ArchiveSource {
    /// "file" or "iso", as describe() writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            ArchiveSource::File => "file",
            ArchiveSource::Iso => "iso",
        }
    }
}

/// What the user pointed at. See the module docs for the fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Game {
    /// The path the user picked (the image, extracted folder or decomp folder).
    pub setting: Option<PathBuf>,
    pub layout: Layout,
    /// The disc image: the read-only source of every file.
    pub iso: Option<PathBuf>,
    /// The writable `files/` root.
    pub files_dir: Option<PathBuf>,
    /// The folder holding main.dol and boot.bin.
    pub sys_dir: Option<PathBuf>,
    /// Why the game cannot be used. Empty when it can.
    pub problem: String,
    /// The build, when it could be named.
    pub version: Option<Version>,
    /// The release a decomp folder is open as.
    pub release: &'static decomp::Release,
}

/// Where a disc file's bytes are: a folder, a plain image, or a compressed image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Source {
    Folder,
    PlainImage,
    CompressedImage,
}

/// A disc file's location: the file holding it, the byte offset and size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Located {
    path: PathBuf,
    offset: u64,
    pub(crate) size: u64,
    source: Source,
}

impl Game {
    fn new(setting: Option<PathBuf>, problem: &str) -> Game {
        Game {
            setting,
            layout: Layout::Unset,
            iso: None,
            files_dir: None,
            sys_dir: None,
            problem: problem.to_string(),
            version: None,
            release: &decomp::RELEASES[0],
        }
    }

    /// Works out the layout of what the user pointed at.
    ///
    /// `path` is the image, extracted folder or decomp folder (`None` gives "no game
    /// selected"). `files` is the extracted folder paired with an image. A
    /// folder that is not a game gives a `problem`, not an error.
    pub fn detect(path: Option<&Path>, files: Option<&Path>) -> Game {
        Game::detect_as(path, files, None)
    }

    /// [`Game::detect`], with a decomp folder open as the release with the ID `release`
    /// when it has it.
    pub fn detect_as(path: Option<&Path>, files: Option<&Path>, release: Option<&str>) -> Game {
        let Some(path) = path.filter(|p| !p.as_os_str().is_empty()) else {
            return Game::new(None, "no game selected");
        };
        let p = config::expand_user(path);
        if !p.exists() {
            return Game::new(Some(p.clone()), &format!("{} does not exist", p.display()));
        }
        let mut g = Game::new(Some(p.clone()), "");
        if p.is_file() {
            if !is_disc_image(&p) {
                return Game::new(Some(p), "not a GameCube disc image or a game folder");
            }
            g.layout = Layout::Iso;
            g.iso = Some(p.clone());
            let stem = p
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let candidates = [
                files.map(PathBuf::from),
                Some(p.with_extension("")),
                p.parent().map(|d| d.join(format!("{stem} (extracted)"))),
            ];
            for cand in candidates.into_iter().flatten() {
                if cand.join("files").is_dir() {
                    g.files_dir = Some(cand.join("files"));
                    g.sys_dir = Some(cand.join("sys"));
                    break;
                }
            }
            g.identify();
            return g;
        }
        if is_decomp_folder(&p) {
            return Game::open_project(&p, release);
        }
        if p.join("files").is_dir() || p.join("sys").is_dir() {
            g.layout = Layout::Dolphin;
            g.files_dir = Some(p.join("files"));
            g.sys_dir = Some(p.join("sys"));
        } else if p.file_name().is_some_and(|n| n == "files")
            && p.parent().is_some_and(|d| d.join("sys").is_dir())
        {
            g.layout = Layout::Dolphin;
            g.files_dir = Some(p.clone());
            g.sys_dir = p.parent().map(|d| d.join("sys"));
        } else if p.join("&&systemdata").is_dir() {
            g.layout = Layout::Gcr;
            g.files_dir = Some(p.clone());
            g.sys_dir = Some(p.join("&&systemdata"));
        } else if p.join(ARCHIVE_NAME).exists()
            || p.join("snd").is_dir()
            || p.join("aaaa.dat").exists()
        {
            g.layout = Layout::Gcr;
            g.files_dir = Some(p.clone());
            g.sys_dir = Some(p.clone());
        } else {
            return Game::new(
                Some(p),
                "folder has neither files/+sys/ nor the game's files",
            );
        }
        g.identify();
        // an image beside the folder is only used if it is the same build
        let want = g
            .version
            .as_ref()
            .map(|v| v.game_id.clone())
            .unwrap_or_else(|| GAME_ID.to_string());
        for cand in images_beside(&p) {
            if image_game_id(&cand).as_deref() == Some(want.as_str()) {
                g.iso = Some(cand);
                break;
            }
        }
        if g.version.is_none() && g.iso.is_some() {
            g.identify();
        }
        if g.archive_path().is_none() {
            g.problem = format!("no {ARCHIVE_NAME} in the folder and no ISO beside it");
        }
        g
    }

    /// Opens a decomp folder as one of its releases (the usual one when `release` isn't
    /// among them): that release's assets folder, its `orig/<ID>/sys`, and the disc image
    /// it was built from (`orig/<ID>/disc_path.txt`) when the editor can read it.
    pub fn open_project(p: &Path, release: Option<&str>) -> Game {
        let all = decomp::releases(p);
        let asked = all.iter().find(|r| Some(r.key) == release);
        let r = asked.or(all.first()).copied();
        let r = r.unwrap_or(&decomp::RELEASES[0]);
        let orig = p.join("orig").join(r.key);
        let mut g = Game::new(Some(p.to_path_buf()), "");
        g.layout = Layout::Decomp;
        g.release = r;
        g.files_dir = Some(p.join(decomp::assets_dir(r)));
        g.sys_dir = Some(orig.join("sys"));
        let sys_dir = g.sys_dir.clone().unwrap_or_default();
        if !decomp::extracted(p, r) {
            g.problem = if decomp::has_own_build(p) {
                "this decomp folder has no extracted assets yet: \
                 run `python build.py --disc <your disc image>` in it first"
            } else {
                "this decomp folder needs the game's files: choose your disc image"
            }
            .to_string();
            return g;
        }
        if !sys_dir.join("boot.bin").is_file() {
            let how = if decomp::has_own_build(p) {
                "run `python build.py --disc <your disc image>` in the decomp folder"
            } else {
                "choose your disc image again"
            };
            g.problem = format!("{} is missing; {how}", sys_dir.display());
            return g;
        }
        // ZZZZ.dat itself is only needed for the files no record points at;
        // use the disc image the folder was built from when the editor can read it.
        let saved = orig.join("disc_path.txt");
        if saved.is_file() {
            if let Ok(text) = fs::read_to_string(&saved) {
                let mut image = PathBuf::from(text.trim());
                if !image.is_absolute() {
                    if let Some(dir) = saved.parent() {
                        image = dir.join(image);
                    }
                }
                if is_image_suffix(&image) && image.is_file() {
                    g.iso = Some(image);
                }
            }
        }
        g.identify();
        g
    }

    /// True for a decomp folder.
    pub fn project(&self) -> bool {
        self.layout == Layout::Decomp
    }

    /// True for a decomp folder the editor extracts the disc into itself.
    pub fn takes_disc(&self) -> bool {
        self.project_root()
            .is_some_and(|r| !decomp::has_own_build(r))
    }

    /// True when it hasn't yet.
    pub fn needs_disc(&self) -> bool {
        self.takes_disc() && !self.ok()
    }

    /// The root of a decomp folder, else `None`.
    pub fn project_root(&self) -> Option<&Path> {
        if self.project() {
            self.setting.as_deref()
        } else {
            None
        }
    }

    /// The start of the disc: boot.bin, then the start of bi2.bin (0x460 bytes
    /// in all, see [`HEADER_LEN`]). Read from the image, or reassembled from the
    /// files a dump keeps them in. The image wins when it is what the user
    /// chose, since the folder paired with it is only a copy.
    ///
    /// Empty when nothing can be read.
    pub fn disc_header(&self) -> Vec<u8> {
        if let (Some(iso), Layout::Iso) = (&self.iso, self.layout) {
            return read_header(iso);
        }
        if let Some(sys) = &self.sys_dir {
            let boot = sys.join("boot.bin");
            if boot.exists() {
                let mut head = fs::read(&boot).unwrap_or_default();
                head.truncate(0x440);
                head.resize(0x440, 0);
                let bi2 = sys.join("bi2.bin");
                if bi2.exists() {
                    let mut part = fs::read(&bi2).unwrap_or_default();
                    part.truncate(0x20);
                    head.extend_from_slice(&part);
                } else {
                    head.extend_from_slice(&[0u8; 0x20]);
                }
                return head;
            }
            // GameCube Rebuilder keeps both in one file
            let hdr = sys.join("ISO.hdr");
            if hdr.exists() {
                let mut h = fs::read(&hdr).unwrap_or_default();
                h.truncate(HEADER_LEN);
                return h;
            }
        }
        if let Some(iso) = &self.iso {
            return read_header(iso);
        }
        Vec::new()
    }

    /// Names this build, and stores it in `version`. A folder that keeps no disc
    /// header (a bare ZZZZ.dat next to snd/, say) leaves the version unknown, and
    /// the reader falls back to the US layout; a header that names a different
    /// game sets `problem` (unless a problem is already set).
    pub fn identify(&mut self) -> Option<Version> {
        let header = self.disc_header();
        if header.len() < 6 {
            self.version = None;
            return None;
        }
        let known = versions::identify(&header).or_else(|e| {
            // a mod can have an ID of its own, but it has the game's files
            let own = versions::identify_mod(&header).filter(|_| self.has_game_files());
            own.ok_or(e)
        });
        match known {
            Ok(v) => self.version = Some(v),
            Err(e) => {
                self.version = None;
                if self.problem.is_empty() {
                    self.problem = e.message().to_string();
                }
            }
        }
        self.version.clone()
    }

    /// Whether the disc or folder has the two archives no other game has.
    fn has_game_files(&self) -> bool {
        let names = ["aaaa.dat", ARCHIVE_NAME];
        if let (Some(iso), Layout::Iso) = (&self.iso, self.layout) {
            return image_files(iso).is_ok_and(|f| names.iter().all(|n| f.contains_key(*n)));
        }
        let dir = self.files_dir.as_ref();
        dir.is_some_and(|d| names.iter().all(|n| d.join(n).is_file()))
    }

    /// True when the game can be used: no problem, and an archive or a project.
    pub fn ok(&self) -> bool {
        self.problem.is_empty() && (self.project() || self.archive_path().is_some())
    }

    /// True when there is an extracted folder to write to.
    pub fn writable(&self) -> bool {
        self.files_dir.as_ref().is_some_and(|d| d.is_dir())
    }

    /// Where ZZZZ.dat is: its extracted file, or the image holding it.
    pub fn archive_path(&self) -> Option<(PathBuf, ArchiveSource)> {
        if let Some(fd) = &self.files_dir {
            let p = fd.join(ARCHIVE_NAME);
            if p.exists() {
                return Some((p, ArchiveSource::File));
            }
        }
        self.iso
            .as_ref()
            .map(|iso| (iso.clone(), ArchiveSource::Iso))
    }

    /// The main executable (`main.dol`, or `Start.dol`), when the folder has one.
    pub fn dol_path(&self) -> Option<PathBuf> {
        let sys = self.sys_dir.as_ref()?;
        ["main.dol", "Start.dol"]
            .iter()
            .map(|name| sys.join(name))
            .find(|p| p.exists())
    }

    /// Where a disc file's bytes are, as `(path, offset, size)`, for a folder or a
    /// plain (uncompressed) image. `None` for a compressed image: its files have
    /// no plain byte range, so use [`Game::read_at`] there. `None` also when the
    /// file is absent.
    pub fn file(&self, rel: &str) -> Option<(PathBuf, u64, u64)> {
        match self.locate(rel).ok().flatten() {
            Some(l) if l.source != Source::CompressedImage => Some((l.path, l.offset, l.size)),
            _ => None,
        }
    }

    /// The bytes of a disc file, or `None` when it is not there (or cannot be read).
    pub fn read_file(&self, rel: &str) -> Option<Vec<u8>> {
        self.read_at(rel, 0, usize::MAX)
    }

    /// Up to `len` bytes of a disc file from `offset`. Short at the end of the
    /// file, empty past it. `None` when the file is not there or cannot be read.
    pub fn read_at(&self, rel: &str, offset: u64, len: usize) -> Option<Vec<u8>> {
        let loc = self.locate(rel).ok()??;
        if offset >= loc.size {
            return Some(Vec::new());
        }
        let n = (loc.size - offset).min(len as u64) as usize;
        let at = loc.offset + offset;
        match loc.source {
            Source::Folder | Source::PlainImage => {
                let mut f = File::open(&loc.path).ok()?;
                f.seek(SeekFrom::Start(at)).ok()?;
                let mut buf = vec![0u8; n];
                let got = read_full(&mut f, &mut buf).ok()?;
                buf.truncate(got);
                Some(buf)
            }
            Source::CompressedImage => ImageReader::open(&loc.path).ok()?.read_at(at, n).ok(),
        }
    }

    /// `{relative path: size}` of the disc files, preferring the folder over the
    /// image for a name in both. Paths use `/`. Keys are sorted.
    pub fn list_files(&self, prefix: &str) -> Result<BTreeMap<String, u64>> {
        let mut out = BTreeMap::new();
        if let Some(iso) = &self.iso {
            for (name, (_off, size)) in image_files(iso)? {
                if name.starts_with(prefix) {
                    out.insert(name, size);
                }
            }
        }
        if let Some(fd) = &self.files_dir {
            if fd.is_dir() {
                let base = if prefix.is_empty() {
                    fd.clone()
                } else {
                    fd.join(prefix)
                };
                if base.exists() {
                    let mut found = Vec::new();
                    walk_files(&base, &mut found)?;
                    for p in found {
                        let rel = p
                            .strip_prefix(fd)
                            .map(|r| r.to_string_lossy().replace('\\', "/"))
                            .unwrap_or_default();
                        let size = fs::metadata(&p)?.len();
                        out.insert(rel, size);
                    }
                }
            }
        }
        Ok(out)
    }

    /// The description the UI and the command line show. Keys and values match
    /// Python's `Game.describe()`.
    pub fn describe(&self) -> Value {
        let arc = self.archive_path();
        let dol = self.dol_path();
        let mut m = Map::new();
        m.insert("setting".into(), path_value(self.setting.as_deref()));
        m.insert("layout".into(), Value::from(self.layout.as_str()));
        m.insert("iso".into(), path_value(self.iso.as_deref()));
        m.insert("files_dir".into(), path_value(self.files_dir.as_deref()));
        m.insert("sys_dir".into(), path_value(self.sys_dir.as_deref()));
        m.insert("dol".into(), path_value(dol.as_deref()));
        m.insert(
            "archive".into(),
            path_value(arc.as_ref().map(|(p, _)| p.as_path())),
        );
        m.insert(
            "archive_source".into(),
            arc.as_ref()
                .map_or(Value::Null, |(_, s)| Value::from(s.as_str())),
        );
        m.insert("writable".into(), Value::from(self.writable()));
        m.insert("ok".into(), Value::from(self.ok()));
        m.insert("problem".into(), Value::from(self.problem.as_str()));
        m.insert("project".into(), Value::from(self.project()));
        m.insert(
            "version".into(),
            self.version
                .as_ref()
                .map_or(Value::Null, |v| Value::from(v.key.as_str())),
        );
        m.insert(
            "version_name".into(),
            self.version
                .as_ref()
                .map_or(Value::Null, |v| Value::from(v.name.as_str())),
        );
        m.insert(
            "region".into(),
            self.version
                .as_ref()
                .map_or(Value::Null, |v| Value::from(v.region.as_str())),
        );
        m.insert(
            "demo".into(),
            Value::from(self.version.as_ref().is_some_and(|v| v.demo)),
        );
        Value::Object(m)
    }

    /// Finds a disc file: the folder first, then the decomp folder's copy, then the image.
    pub(crate) fn locate(&self, rel: &str) -> Result<Option<Located>> {
        if let Some(fd) = &self.files_dir {
            let p = fd.join(rel);
            if p.exists() {
                let size = fs::metadata(&p)?.len();
                return Ok(Some(Located {
                    path: p,
                    offset: 0,
                    size,
                    source: Source::Folder,
                }));
            }
        }
        if self.project() {
            if let Some(setting) = &self.setting {
                let orig = setting.join("orig").join(self.release.key);
                let p = orig.join("files").join(rel);
                if p.exists() {
                    let size = fs::metadata(&p)?.len();
                    return Ok(Some(Located {
                        path: p,
                        offset: 0,
                        size,
                        source: Source::Folder,
                    }));
                }
            }
        }
        if let Some(iso) = &self.iso {
            let files = image_files(iso)?;
            if let Some(&(offset, size)) = files.get(rel) {
                let source = if is_plain_image(iso) {
                    Source::PlainImage
                } else {
                    Source::CompressedImage
                };
                return Ok(Some(Located {
                    path: iso.clone(),
                    offset,
                    size,
                    source,
                }));
            }
        }
        Ok(None)
    }
}

fn path_value(p: Option<&Path>) -> Value {
    match p {
        Some(p) => Value::from(p.to_string_lossy().into_owned()),
        None => Value::Null,
    }
}

/// True for a decomp folder: a release's `config/<ID>/assets.txt`, with mssb-dtk's
/// `configure.py` or a `build.py` of its own.
pub fn is_decomp_folder(p: &Path) -> bool {
    (p.join("configure.py").is_file() || decomp::has_own_build(p))
        && !decomp::releases(p).is_empty()
}

fn is_image_suffix(p: &Path) -> bool {
    p.extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .is_some_and(|e| IMAGE_SUFFIXES.contains(&e.as_str()))
}

/// Image files in `dir`, `.iso` first, then `.gcm`, then the other formats, each sorted by name.
fn images_beside(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<(u8, String, PathBuf)> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && is_image_suffix(p))
        .map(|p| {
            let ext = p
                .extension()
                .map(|e| e.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            let rank = match ext.as_str() {
                "iso" => 0,
                "gcm" => 1,
                _ => 2,
            };
            (
                rank,
                p.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                p,
            )
        })
        .collect();
    found.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    found.into_iter().map(|(_, _, p)| p).collect()
}

/// Reads up to `buf.len()` bytes, stopping early only at the end of the input.
fn read_full<R: Read + ?Sized>(r: &mut R, buf: &mut [u8]) -> io::Result<usize> {
    let mut done = 0;
    while done < buf.len() {
        match r.read(&mut buf[done..])? {
            0 => break,
            n => done += n,
        }
    }
    Ok(done)
}

/// Every regular file under `dir`, recursively, without following symlinked folders.
fn walk_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let p = entry?.path();
        let meta = fs::symlink_metadata(&p)?;
        if meta.is_dir() {
            walk_files(&p, out)?;
        } else if p.is_file() {
            out.push(p);
        }
    }
    Ok(())
}

/// True when the file is a plain GameCube image: the magic word sits at 0x1C.
pub fn is_plain_image(p: &Path) -> bool {
    let Ok(mut f) = File::open(p) else {
        return false;
    };
    let mut magic = [0u8; 4];
    f.seek(SeekFrom::Start(0x1C)).is_ok()
        && read_full(&mut f, &mut magic).is_ok_and(|n| n == 4)
        && magic == GC_MAGIC
}

/// True when nod opens the file as a GameCube disc (any format it reads).
fn is_disc_image(p: &Path) -> bool {
    is_plain_image(p) || disc::open_image(p).is_ok()
}

/// The six-character game id of an image, or `None` when it cannot be read.
fn image_game_id(p: &Path) -> Option<String> {
    if is_plain_image(p) {
        let mut f = File::open(p).ok()?;
        let mut id = [0u8; 6];
        let n = read_full(&mut f, &mut id).ok()?;
        return Some(ascii_lossy(&id[..n]));
    }
    let (disc, _part) = disc::open_image(p).ok()?;
    Some(disc.header().game_id_str().to_string())
}

/// Decodes bytes as ASCII the way Python's `decode("ascii", "replace")` does.
fn ascii_lossy(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|&b| if b < 0x80 { b as char } else { '\u{FFFD}' })
        .collect()
}

/// The game ID of a disc image. None when the image can't be read.
pub(crate) fn image_id(iso: &Path) -> Option<String> {
    let header = read_header(iso);
    Some(String::from_utf8_lossy(header.get(..6)?).into_owned())
}

/// The first [`HEADER_LEN`] bytes of an image's data partition (boot.bin, then
/// the start of bi2.bin). Empty when the image cannot be read.
fn read_header(iso: &Path) -> Vec<u8> {
    ImageReader::open(iso)
        .and_then(|mut r| r.read_at(0, HEADER_LEN))
        .unwrap_or_default()
}

/// The raw bytes of an image's fst.bin. A plain image gives its table from
/// offset 0x424; a compressed one gives the table nod reads.
///
/// Empty when a plain image's table is larger than [`FST_MAX`].
fn image_fst_bytes(path: &Path) -> Result<Vec<u8>> {
    if is_plain_image(path) {
        let mut f = File::open(path).with_context(|| format!("opening {}", path.display()))?;
        f.seek(SeekFrom::Start(0x424))?;
        let mut hdr = [0u8; 8];
        if read_full(&mut f, &mut hdr)? < 8 {
            bail!("{} is too short for a disc header", path.display());
        }
        let fst_off = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as u64;
        let fst_size = u32::from_be_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as u64;
        if fst_size > FST_MAX {
            return Ok(Vec::new());
        }
        f.seek(SeekFrom::Start(fst_off))?;
        let mut fst = vec![0u8; fst_size as usize];
        let got = read_full(&mut f, &mut fst)?;
        fst.truncate(got);
        Ok(fst)
    } else {
        let (_disc, mut part) = disc::open_image(path)?;
        let meta = part
            .meta()
            .map_err(|e| anyhow!("reading disc metadata: {e}"))?;
        Ok(meta.raw_fst.to_vec())
    }
}

/// Parses a GameCube file system table (fst.bin) into `{path: (offset, size)}`.
///
/// Port of Python's `read_fst`: entry 0 is the root, a directory entry sets the
/// prefix for the entries up to its end index, and a name is a NUL-terminated
/// string in the table after the entries. A table too short to hold its
/// entries, or with a name that never ends, is an error (Python raised).
pub fn parse_fst(fst: &[u8]) -> Result<BTreeMap<String, (u64, u64)>> {
    let mut files = BTreeMap::new();
    if fst.len() < 12 {
        return Ok(files);
    }
    let count = u32::from_be_bytes([fst[8], fst[9], fst[10], fst[11]]) as usize;
    let strings = count
        .checked_mul(12)
        .ok_or_else(|| anyhow!("fst entry count {count} overflows"))?;
    let name_at = |off: usize| -> Result<String> {
        let start = strings
            .checked_add(off)
            .filter(|&s| s <= fst.len())
            .ok_or_else(|| anyhow!("fst name offset {off:#x} is past the table"))?;
        let end = fst[start..]
            .iter()
            .position(|&b| b == 0)
            .map(|n| start + n)
            .ok_or_else(|| anyhow!("fst name at {start:#x} is not terminated"))?;
        Ok(ascii_lossy(&fst[start..end]))
    };
    // (end index, prefix) of each open directory
    let mut dirs: Vec<(usize, String)> = Vec::new();
    for i in 1..count {
        let base = i * 12;
        if base + 12 > fst.len() {
            bail!("fst entry {i} is past the end of the table");
        }
        let flag = fst[base];
        let name_off =
            u32::from_be_bytes([0, fst[base + 1], fst[base + 2], fst[base + 3]]) as usize;
        let a =
            u32::from_be_bytes([fst[base + 4], fst[base + 5], fst[base + 6], fst[base + 7]]) as u64;
        let b = u32::from_be_bytes([fst[base + 8], fst[base + 9], fst[base + 10], fst[base + 11]])
            as u64;
        while dirs.last().is_some_and(|d| i >= d.0) {
            dirs.pop();
        }
        let prefix = dirs.last().map(|d| d.1.clone()).unwrap_or_default();
        let name = name_at(name_off)?;
        if !crate::fst::usable_name(&name) {
            bail!("fst entry {i}: unusable name {name:?}");
        }
        if flag != 0 {
            dirs.push((b as usize, format!("{prefix}{name}/")));
        } else {
            files.insert(format!("{prefix}{name}"), (a, b));
        }
    }
    Ok(files)
}

/// `{path: (offset, size)}` for every file in a disc image (plain or compressed).
pub fn image_files(path: &Path) -> Result<BTreeMap<String, (u64, u64)>> {
    parse_fst(&image_fst_bytes(path)?)
}

/// Reads bytes of a disc image at partition offsets: from the file for a plain
/// image, through nod otherwise. The offsets are the ones file system table
/// entries and the boot header use.
pub(crate) enum ImageReader {
    Plain(File),
    Partition(Box<dyn nod::PartitionBase>),
}

impl ImageReader {
    /// Opens `path` for reading at partition offsets.
    pub(crate) fn open(path: &Path) -> Result<Self> {
        if is_plain_image(path) {
            let f = File::open(path).with_context(|| format!("opening {}", path.display()))?;
            return Ok(ImageReader::Plain(f));
        }
        let (_disc, part) = disc::open_image(path)?;
        Ok(ImageReader::Partition(part))
    }

    /// Reads into `buf` from `offset`, returning how many bytes came back (fewer at the end).
    pub(crate) fn read_into(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            ImageReader::Plain(f) => {
                f.seek(SeekFrom::Start(offset))?;
                read_full(f, buf)
            }
            ImageReader::Partition(p) => {
                p.seek(SeekFrom::Start(offset))?;
                read_full(p, buf)
            }
        }
    }

    /// Up to `len` bytes from `offset`.
    pub(crate) fn read_at(&mut self, offset: u64, len: usize) -> Result<Vec<u8>> {
        let mut buf = vec![0u8; len];
        let n = self.read_into(offset, &mut buf)?;
        buf.truncate(n);
        Ok(buf)
    }
}

/// ZZZZ.dat's bytes, wherever they live. `base` is the archive's offset in the
/// image (0 for a file). `size` is the archive's size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Archive {
    pub path: PathBuf,
    pub base: u64,
    pub size: u64,
    pub source: ArchiveSource,
}

impl Archive {
    /// `length` bytes at `offset` within the archive. Errors when the range is
    /// outside the archive.
    ///
    /// For a file the size is checked again on each read, because the editor
    /// may have appended to it. Python stored the new size, this does not.
    pub fn read(&self, offset: u64, length: u64) -> Result<Vec<u8>> {
        cancel::check()?;
        let mut size = self.size;
        let end = offset.checked_add(length);
        if self.source == ArchiveSource::File && end.is_none_or(|e| e > size) {
            size = fs::metadata(&self.path)?.len();
        }
        if end.is_none_or(|e| e > size) {
            bail!("read outside archive: {offset:#x}+{length:#x}");
        }
        let at = self.base + offset;
        let n = length as usize;
        match self.source {
            ArchiveSource::File => {
                let mut f = File::open(&self.path)
                    .with_context(|| format!("opening {}", self.path.display()))?;
                f.seek(SeekFrom::Start(at))?;
                let mut buf = vec![0u8; n];
                let got = read_full(&mut f, &mut buf)?;
                buf.truncate(got);
                Ok(buf)
            }
            ArchiveSource::Iso => ImageReader::open(&self.path)?.read_at(at, n),
        }
    }
}

/// Finds ZZZZ.dat for `game` (or the configured game when `None`).
pub fn find_archive(game: Option<&Game>) -> Result<Archive> {
    let owned;
    let game = match game {
        Some(g) => g,
        None => {
            owned = current_game();
            &owned
        }
    };
    let Some((path, source)) = game.archive_path() else {
        if game.problem.is_empty() {
            bail!("could not find {ARCHIVE_NAME}");
        }
        bail!("{}", game.problem);
    };
    match source {
        ArchiveSource::File => {
            let size = fs::metadata(&path)?.len();
            Ok(Archive {
                path,
                base: 0,
                size,
                source,
            })
        }
        ArchiveSource::Iso => {
            let files = image_files(&path)?;
            let &(off, size) = files.get(ARCHIVE_NAME).ok_or_else(|| {
                anyhow!(
                    "{} has no {ARCHIVE_NAME}; is it a Mario Superstar Baseball image?",
                    path.display()
                )
            })?;
            Ok(Archive {
                path,
                base: off,
                size,
                source,
            })
        }
    }
}

/// Where a dump of `game` goes when no folder is given, or `None` without an image.
pub fn default_dump_dir(game: &Game) -> Option<PathBuf> {
    if let Some(fd) = &game.files_dir {
        if game.layout != Layout::Iso {
            return if game.layout == Layout::Dolphin {
                fd.parent().map(Path::to_path_buf)
            } else {
                Some(fd.clone())
            };
        }
    }
    let iso = game.iso.as_ref()?;
    let stem = iso.file_stem()?.to_string_lossy().into_owned();
    iso.parent().map(|d| d.join(format!("{stem} (extracted)")))
}

/// Groups digits in threes, as Python's `{n:,}` does.
fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Copies byte ranges of an image to files, skipping files already there.
struct Dumper<'a, 'b> {
    reader: ImageReader,
    dest: PathBuf,
    done: u64,
    total: u64,
    log: &'a mut dyn FnMut(&str),
    progress: Option<&'b mut dyn FnMut(u64, u64)>,
}

impl Dumper<'_, '_> {
    /// Writes `size` bytes at `offset` to `out`, through a `.part` file. A file
    /// already at `out` is whole, and is kept: it can have the user's edits.
    fn copy(&mut self, offset: u64, size: u64, out: &Path) -> Result<()> {
        if let Ok(there) = fs::metadata(out) {
            if there.len() != size {
                let shown = out.strip_prefix(&self.dest).unwrap_or(out);
                (self.log)(&format!("  {} was changed: kept", shown.display()));
            }
            self.done += size;
            return Ok(());
        }
        if let Some(parent) = out.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut part_name = out.file_name().unwrap_or_default().to_os_string();
        part_name.push(".part");
        let tmp = out.with_file_name(part_name);
        {
            let mut f =
                File::create(&tmp).with_context(|| format!("creating {}", tmp.display()))?;
            let mut left = size;
            let mut buf = vec![0u8; COPY_CHUNK.min(size.max(1) as usize)];
            while left > 0 {
                let want = (left as usize).min(COPY_CHUNK);
                let n = self
                    .reader
                    .read_into(offset + (size - left), &mut buf[..want])?;
                if n == 0 {
                    // a short file would pass for a whole one the next time
                    drop(f);
                    let _ = fs::remove_file(&tmp);
                    bail!(
                        "the disc image ends before {} does: the image is incomplete",
                        out.file_name().unwrap_or_default().to_string_lossy()
                    );
                }
                if let Err(e) = cancel::check() {
                    drop(f);
                    let _ = fs::remove_file(&tmp);
                    return Err(e);
                }
                f.write_all(&buf[..n])?;
                left -= n as u64;
                self.done += n as u64;
                if let Some(cb) = self.progress.as_mut() {
                    cb(self.done, self.total);
                }
            }
        }
        fs::rename(&tmp, out)?;
        let shown = out.strip_prefix(&self.dest).unwrap_or(out);
        (self.log)(&format!(
            "  {} ({} bytes)",
            shown.display(),
            thousands(size)
        ));
        Ok(())
    }
}

/// Extracts the game's files out of an image into a Dolphin-style dump:
/// `<dest>/files/...` and `<dest>/sys/{main.dol,boot.bin,bi2.bin,apploader.img,fst.bin}`.
///
/// Files already there are left alone, as they can be edited. `only` is a comma
/// list of path prefixes (e.g. `snd/` or `ZZZZ.dat,aaaa.dat`); `sys/` is always
/// written. For a plain image layout the dump is then paired with the image in
/// config.json, so editing writes there.
///
/// `game` defaults to the configured game. `dest` defaults to
/// [`default_dump_dir`].
pub fn dump_iso(
    dest: Option<&Path>,
    only: Option<&str>,
    log: &mut dyn FnMut(&str),
    progress: Option<&mut dyn FnMut(u64, u64)>,
    game: Option<&Game>,
) -> Result<PathBuf> {
    let owned;
    let game = match game {
        Some(g) => g,
        None => {
            owned = current_game();
            &owned
        }
    };
    let Some(iso) = game.iso.clone() else {
        bail!("no ISO to dump from");
    };
    let prefixes: Vec<&str> = only
        .map(|s| {
            s.split(',')
                .map(str::trim)
                .filter(|x| !x.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let dest = match dest {
        Some(d) => d.to_path_buf(),
        None => default_dump_dir(game).ok_or_else(|| anyhow!("no folder to dump into"))?,
    };
    let files_dir = dest.join("files");
    let sys_dir = dest.join("sys");
    let files = image_files(&iso)?;
    let todo: Vec<(String, u64, u64)> = files
        .iter()
        .filter(|(p, _)| prefixes.is_empty() || prefixes.iter().any(|x| p.starts_with(x)))
        .map(|(p, &(o, s))| (p.clone(), o, s))
        .collect();
    let total: u64 = todo.iter().map(|t| t.2).sum();
    let mut reader = ImageReader::open(&iso)?;

    let hdr = reader.read_at(0x420, 12)?;
    if hdr.len() < 12 {
        bail!("{} has no disc header", iso.display());
    }
    let dol_off = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as u64;
    let fst_off = u32::from_be_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as u64;
    let fst_size = u32::from_be_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]) as u64;
    let apl = reader.read_at(0x2440 + 0x14, 8)?;
    if apl.len() < 8 {
        bail!("{} has no apploader header", iso.display());
    }
    let apl_len = u32::from_be_bytes([apl[0], apl[1], apl[2], apl[3]]) as u64;
    let apl_trailer = u32::from_be_bytes([apl[4], apl[5], apl[6], apl[7]]) as u64;
    let dol_hdr = reader.read_at(dol_off, 0x100)?;
    if dol_hdr.len() < 0xD8 {
        bail!("{} has a short main.dol header", iso.display());
    }
    let dol_len = (0..18)
        .filter_map(|i| {
            let o = be32_at(&dol_hdr, i * 4)?;
            let s = be32_at(&dol_hdr, 0x90 + i * 4)?;
            (s != 0).then_some(o as u64 + s as u64)
        })
        .max()
        .unwrap_or(0x100);

    let mut dumper = Dumper {
        reader,
        dest: dest.clone(),
        done: 0,
        total,
        log,
        progress,
    };
    dumper.copy(0, 0x440, &sys_dir.join("boot.bin"))?;
    dumper.copy(0x440, 0x2000, &sys_dir.join("bi2.bin"))?;
    dumper.copy(fst_off, fst_size, &sys_dir.join("fst.bin"))?;
    dumper.copy(
        0x2440,
        0x20 + apl_len + apl_trailer,
        &sys_dir.join("apploader.img"),
    )?;
    dumper.copy(dol_off, dol_len, &sys_dir.join("main.dol"))?;
    for (path, off, size) in &todo {
        dumper.copy(*off, *size, &files_dir.join(path))?;
    }
    if game.layout == Layout::Iso {
        set_game(&iso, Some(dest.as_path()))?;
    }
    Ok(dest)
}

/// The big-endian u32 at `off` in `b`, if it is there.
fn be32_at(b: &[u8], off: usize) -> Option<u32> {
    let bytes = b.get(off..off + 4)?;
    Some(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// A folder listing for the file browser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListDir {
    /// The folder listed.
    pub path: String,
    /// The folder above, or `""` at the top.
    pub parent: String,
    /// Sub-folder names, sorted case-insensitively.
    pub dirs: Vec<String>,
    /// Disc images in the folder: `(name, size)`, sorted like `dirs`.
    pub files: Vec<(String, u64)>,
    /// The layout the folder looks like, or `""`.
    pub layout: String,
}

/// Lists a folder for the file browser. `None` gives the drive letters on
/// Windows and `/` elsewhere. A path that is not a folder is an error.
pub fn list_dir(path: Option<&str>) -> Result<ListDir> {
    let path = match path {
        Some(p) if !p.is_empty() => p.to_string(),
        _ => {
            if cfg!(windows) {
                let drives: Vec<String> = ('A'..='Z')
                    .map(|c| format!("{c}:\\"))
                    .filter(|d| Path::new(d).exists())
                    .collect();
                return Ok(ListDir {
                    path: String::new(),
                    parent: String::new(),
                    dirs: drives,
                    files: Vec::new(),
                    layout: String::new(),
                });
            }
            "/".to_string()
        }
    };
    let p = PathBuf::from(&path);
    if !p.is_dir() {
        bail!("{} is not a folder", p.display());
    }
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    if let Ok(entries) = fs::read_dir(&p) {
        let mut entries: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        entries.sort_by_key(|e| {
            e.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_lowercase()
        });
        for c in entries {
            let name = c
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            if c.is_dir() {
                dirs.push(name);
            } else if is_image_suffix(&c) {
                if let Ok(meta) = fs::metadata(&c) {
                    files.push((name, meta.len()));
                }
            }
        }
    }
    let parent = p
        .parent()
        .map(|d| d.to_string_lossy().into_owned())
        .unwrap_or_default();
    let names = ["files", "sys", "&&systemdata", "snd", "assets"];
    let layout = if dirs.iter().any(|d| names.contains(&d.as_str())) {
        Game::detect(Some(&p), None).layout.as_str().to_string()
    } else {
        String::new()
    };
    Ok(ListDir {
        path: p.to_string_lossy().into_owned(),
        parent,
        dirs,
        files,
        layout,
    })
}

/// The decomp repository root, for symbol names: `MSSB_DECOMP`, then the
/// `decomp_path.txt` beside the executable, then a sibling "MSSB Decomp" folder
/// (or one further up) with an `orig/` folder in it.
pub fn decomp_root() -> Option<PathBuf> {
    if let Some(env) = std::env::var_os("MSSB_DECOMP").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(env));
    }
    let exe = config::exe_dir();
    let cfg = exe.join("decomp_path.txt");
    if cfg.is_file() {
        if let Ok(text) = fs::read_to_string(&cfg) {
            return Some(resolve_path(&exe.join(text.trim())));
        }
    }
    for dir in exe.ancestors() {
        let cand = dir.join("MSSB Decomp");
        if cand.join("orig").is_dir() {
            return Some(resolve_path(&cand));
        }
    }
    None
}

/// The game the program works on: `MSSB_GAME` first (as `MSSB_RELEASE`, for a decomp folder), then the configured game,
/// then the decomp's `orig/GYQE01`. With none of them, a game with a problem.
pub fn current_game() -> Game {
    if let Some(env) = std::env::var_os("MSSB_GAME").filter(|v| !v.is_empty()) {
        let release = std::env::var("MSSB_RELEASE").ok();
        return Game::detect_as(Some(Path::new(&env)), None, release.as_deref());
    }
    let cfg = load_config();
    if let Some(game) = game_setting(&cfg) {
        let release = config::release_setting(&cfg, &game);
        return Game::detect_as(Some(&game), files_setting(&cfg).as_deref(), release);
    }
    if let Some(root) = decomp_root() {
        let orig = root.join("orig").join(GAME_ID);
        if orig.is_dir() {
            return Game::detect(Some(&orig), None);
        }
    }
    Game::new(None, "no game selected")
}

/// Chooses the game: checks it, then saves it (and the paired folder) to config.json.
///
/// Errors with the detection problem when the game cannot be used. A decomp folder that only
/// lacks the disc's files can be: they are extracted into it once it is open.
pub fn set_game(path: &Path, files: Option<&Path>) -> Result<Game> {
    let g = Game::detect(Some(path), files);
    if !g.problem.is_empty() && !g.needs_disc() {
        bail!("{}", g.problem);
    }
    let mut cfg = load_config();
    let resolved = resolve_path(path);
    let paired = files.map(resolve_path);
    config::set_game_setting(&mut cfg, &resolved, paired.as_deref());
    save_config(&cfg)?;
    Ok(g)
}

/// Opens the current decomp folder as another of its releases, and remembers it for that
/// folder.
pub fn set_release(key: &str) -> Result<Game> {
    let mut cfg = load_config();
    let folder = game_setting(&cfg).filter(|p| is_decomp_folder(p));
    let folder = folder.context("open a decomp folder first")?;
    let r = decomp::release(key)?;
    if !decomp::releases(&folder).contains(&r) {
        bail!(
            "this folder's mssb-dtk can't build the {} release: update it from ProjectRio/mssb-dtk",
            r.word
        );
    }
    config::set_release_setting(&mut cfg, &folder, r.key);
    save_config(&cfg)?;
    Ok(current_game())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh, empty folder for one test.
    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir()
            .join(format!("mssb-game-test-{}", std::process::id()))
            .join(name);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_mods_own_id_is_known_by_the_games_files() {
        let dir = temp_dir("own-id");
        for d in ["files", "sys"] {
            fs::create_dir_all(dir.join(d)).unwrap();
        }
        let mut boot = vec![0u8; 0x440];
        boot[..6].copy_from_slice(b"GYQE77");
        fs::write(dir.join("sys/boot.bin"), &boot).unwrap();
        let mut bi2 = vec![0u8; 0x2000];
        bi2[0x1B] = 1;
        fs::write(dir.join("sys/bi2.bin"), &bi2).unwrap();
        fs::write(dir.join("files").join(ARCHIVE_NAME), b"x").unwrap();
        // one of the two files isn't enough
        let g = Game::detect(Some(&dir), None);
        assert!(g.version.is_none() && !g.ok());
        fs::write(dir.join("files/aaaa.dat"), b"x").unwrap();
        let g = Game::detect(Some(&dir), None);
        assert!(g.ok(), "{}", g.problem);
        let v = g.version.unwrap();
        assert_eq!((v.key.as_str(), v.game_id.as_str()), (GAME_ID, "GYQE77"));
    }

    /// A small plain GameCube image: a boot header with `GYQE01`, a file system
    /// table with `ZZZZ.dat` (2 KiB of pattern) and `snd/a.bin` ("hello").
    fn write_synthetic_iso(path: &Path) {
        let mut img = vec![0u8; 0x4000];
        img[0..6].copy_from_slice(b"GYQE01");
        img[0x1C..0x20].copy_from_slice(&GC_MAGIC);
        let fst_off = 0x1000usize;
        let names = b"\0ZZZZ.dat\0snd\0a.bin\0";
        let count = 4u32;
        let mut fst = Vec::new();
        let entry = |flag: u8, name: u32, a: u32, b: u32| -> Vec<u8> {
            let mut e = vec![flag];
            e.extend_from_slice(&name.to_be_bytes()[1..]);
            e.extend_from_slice(&a.to_be_bytes());
            e.extend_from_slice(&b.to_be_bytes());
            e
        };
        fst.extend(entry(1, 0, 0, count));
        fst.extend(entry(0, 1, 0x2000, 0x800));
        fst.extend(entry(1, 10, 0, 4));
        fst.extend(entry(0, 14, 0x3000, 5));
        fst.extend_from_slice(names);
        img[fst_off..fst_off + fst.len()].copy_from_slice(&fst);
        img[0x420..0x424].copy_from_slice(&0x2000u32.to_be_bytes());
        img[0x424..0x428].copy_from_slice(&(fst_off as u32).to_be_bytes());
        img[0x428..0x42C].copy_from_slice(&(fst.len() as u32).to_be_bytes());
        for (i, b) in img[0x2000..0x2800].iter_mut().enumerate() {
            *b = (i % 251) as u8;
        }
        img[0x3000..0x3005].copy_from_slice(b"hello");
        fs::write(path, img).unwrap();
    }

    #[test]
    fn parse_fst_builds_paths_from_directories() {
        let mut fst = Vec::new();
        let entry = |flag: u8, name: u32, a: u32, b: u32| -> Vec<u8> {
            let mut e = vec![flag];
            e.extend_from_slice(&name.to_be_bytes()[1..]);
            e.extend_from_slice(&a.to_be_bytes());
            e.extend_from_slice(&b.to_be_bytes());
            e
        };
        fst.extend(entry(1, 0, 0, 4));
        fst.extend(entry(0, 1, 0x100, 0x20));
        fst.extend(entry(1, 9, 0, 4));
        fst.extend(entry(0, 13, 0x200, 7));
        fst.extend_from_slice(b"\0top.bin\0snd\0x.bin\0");
        let files = parse_fst(&fst).unwrap();
        assert_eq!(files.get("top.bin"), Some(&(0x100, 0x20)));
        assert_eq!(files.get("snd/x.bin"), Some(&(0x200, 7)));
        assert_eq!(files.len(), 2);
    }

    #[test]
    fn parse_fst_refuses_a_truncated_table() {
        let mut fst = vec![1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 3];
        fst.extend_from_slice(&[0u8; 12]);
        assert!(parse_fst(&fst).is_err());
        assert!(parse_fst(&[1, 2, 3]).unwrap().is_empty());
    }

    #[test]
    fn a_plain_image_is_read_and_described() {
        let dir = temp_dir("plain-image");
        let iso = dir.join("game.iso");
        write_synthetic_iso(&iso);
        let g = Game::detect(Some(&iso), None);
        assert!(g.ok(), "problem: {}", g.problem);
        assert_eq!(g.layout, Layout::Iso);
        assert_eq!(g.version.as_ref().map(|v| v.key.as_str()), Some("GYQE01"));
        let files = g.list_files("").unwrap();
        assert_eq!(files.get("ZZZZ.dat"), Some(&0x800));
        assert_eq!(files.get("snd/a.bin"), Some(&5));
        assert_eq!(g.read_file("snd/a.bin").as_deref(), Some(&b"hello"[..]));
        assert_eq!(g.read_at("snd/a.bin", 1, 3).as_deref(), Some(&b"ell"[..]));
        assert_eq!(g.read_at("snd/a.bin", 9, 3).as_deref(), Some(&b""[..]));
        assert_eq!(g.file("snd/a.bin").map(|f| (f.1, f.2)), Some((0x3000, 5)));
        let arc = find_archive(Some(&g)).unwrap();
        assert_eq!((arc.base, arc.size), (0x2000, 0x800));
        assert_eq!(arc.read(0, 4).unwrap(), vec![0, 1, 2, 3]);
        assert!(arc.read(0x7FF, 2).is_err());
        let d = g.describe();
        assert_eq!(d["layout"], "iso");
        assert_eq!(d["archive_source"], "iso");
        assert_eq!(d["version"], "GYQE01");
        assert_eq!(d["demo"], false);
    }

    #[test]
    fn a_folder_without_a_header_has_no_version() {
        let dir = temp_dir("bare-folder");
        fs::create_dir_all(dir.join("files")).unwrap();
        fs::create_dir_all(dir.join("sys")).unwrap();
        fs::write(dir.join("files").join(ARCHIVE_NAME), vec![0u8; 0x800]).unwrap();
        let g = Game::detect(Some(&dir), None);
        assert!(g.ok(), "problem: {}", g.problem);
        assert_eq!(g.layout, Layout::Dolphin);
        assert!(g.version.is_none());
        assert_eq!(g.describe()["archive_source"], "file");
    }

    #[test]
    fn a_missing_path_or_no_path_is_a_problem() {
        assert_eq!(Game::detect(None, None).problem, "no game selected");
        let missing = temp_dir("missing").join("nope.iso");
        let g = Game::detect(Some(&missing), None);
        assert!(g.problem.ends_with("does not exist"));
        assert!(!g.ok());
    }

    #[test]
    fn a_non_image_file_is_a_problem() {
        let dir = temp_dir("not-image");
        let f = dir.join("notes.txt");
        fs::write(&f, b"hello there").unwrap();
        let g = Game::detect(Some(&f), None);
        assert!(g.problem.starts_with("not a GameCube disc image"));
    }

    #[test]
    fn describe_keys_are_stable() {
        // The key set of describe() is part of the output. This fails if it changes.
        let g = Game::detect(None, None);
        let mut keys: Vec<String> = g.describe().as_object().unwrap().keys().cloned().collect();
        let mut want = vec![
            "setting",
            "layout",
            "iso",
            "files_dir",
            "sys_dir",
            "dol",
            "archive",
            "archive_source",
            "writable",
            "ok",
            "problem",
            "project",
            "version",
            "version_name",
            "region",
            "demo",
        ];
        want.sort();
        keys.sort();
        assert_eq!(keys, want.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    }
}
