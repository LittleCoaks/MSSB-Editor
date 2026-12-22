//! Reading a disc (image or extracted folder) and the `extract` command.

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use sha1::{Digest, Sha1};

use crate::{aaaa, fst, layout};

/// Known SHA-1s of the vanilla US (GYQE01) code files.
pub const KNOWN_SHA1: [(&str, &str); 4] = [
    ("sys/main.dol", "8a7f951cd701a9db6ed13a0bd59456d7a44b6fbb"),
    (
        "files/menus.rel",
        "ae9bdc7539687948695e55e5287eab8d899ce46a",
    ),
    ("files/game.rel", "24a9d049c5620aa1dbc76aad7d3ed89ac06e01ac"),
    (
        "files/debug.rel",
        "1078bab4fa28a1ca4df173267205559de3fc0cb8",
    ),
];

pub fn sha1_hex(data: &[u8]) -> String {
    Sha1::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Names of the files in `sys/` (Dolphin's "Extract Entire Disc" layout).
pub const SYS_FILES: [&str; 5] = [
    "boot.bin",
    "bi2.bin",
    "apploader.img",
    "main.dol",
    "fst.bin",
];

/// True if `p` looks like an extracted disc folder.
pub fn is_extracted_dir(p: &Path) -> bool {
    p.join("sys/main.dol").is_file() && p.join("files").is_dir()
}

/// Copy a directory tree (following symlinks in the source).
pub fn copy_tree(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;
    for e in fs::read_dir(src).with_context(|| format!("reading {}", src.display()))? {
        let e = e?;
        let (s, d) = (e.path(), dst.join(e.file_name()));
        if s.is_dir() {
            copy_tree(&s, &d)?;
        } else {
            fs::copy(&s, &d).with_context(|| format!("copying {}", s.display()))?;
        }
    }
    Ok(())
}

/// Files kept by a code-only extract: what the build reads besides sys/.
pub const CODE_FILES: [&str; 1] = ["aaaa.dat"];

/// Open a GameCube disc image's data partition.
pub fn open_image(image: &Path) -> Result<(nod::Disc, Box<dyn nod::PartitionBase>)> {
    let disc =
        nod::Disc::new(image).map_err(|e| anyhow::anyhow!("opening {}: {e}", image.display()))?;
    if !disc.header().is_gamecube() {
        bail!(
            "{} is not a GameCube disc (only GameCube images are supported)",
            image.display()
        );
    }
    let part = disc
        .open_partition_kind(nod::PartitionKind::Data)
        .map_err(|e| anyhow::anyhow!("opening data partition: {e}"))?;
    Ok((disc, part))
}

/// Extract a disc image into Dolphin's layout under `out`. With `code_only`,
/// files/ gets only CODE_FILES.
fn extract_image(image: &Path, out: &Path, code_only: bool) -> Result<()> {
    let (disc, mut part) = open_image(image)?;
    println!(
        "Disc: {} ({})",
        disc.header().game_title_str(),
        disc.header().game_id_str()
    );
    let meta = part
        .meta()
        .map_err(|e| anyhow::anyhow!("reading disc metadata: {e}"))?;

    let sys = out.join("sys");
    fs::create_dir_all(&sys)?;
    fs::write(sys.join("boot.bin"), &meta.raw_boot[..])?;
    fs::write(sys.join("bi2.bin"), &meta.raw_bi2[..])?;
    fs::write(sys.join("apploader.img"), &meta.raw_apploader)?;
    fs::write(sys.join("main.dol"), &meta.raw_dol)?;
    fs::write(sys.join("fst.bin"), &meta.raw_fst)?;

    let entries = fst::parse(&meta.raw_fst)?;
    let mut files = fst::files(&entries)?;
    if code_only {
        files.retain(|(_, p)| CODE_FILES.contains(&p.as_str()));
    }
    println!("Extracting {} files", files.len());
    let root = out.join("files");
    fs::create_dir_all(&root)?;
    let mut buf = vec![0u8; 1 << 20];
    for (idx, path) in files {
        let fst::Kind::File { offset, size } = entries[idx].kind else {
            unreachable!()
        };
        let dst = root.join(&path);
        if let Some(p) = dst.parent() {
            fs::create_dir_all(p)?;
        }
        part.seek(SeekFrom::Start(offset as u64))?;
        // under another name until it is whole
        let mut tmp = dst.clone().into_os_string();
        tmp.push(".part");
        let mut f = io::BufWriter::new(
            File::create(&tmp).with_context(|| format!("creating {}", dst.display()))?,
        );
        let mut left = size as u64;
        while left > 0 {
            let n = left.min(buf.len() as u64) as usize;
            part.read_exact(&mut buf[..n])
                .with_context(|| format!("reading {path} from the disc"))?;
            io::Write::write_all(&mut f, &buf[..n])?;
            left -= n as u64;
        }
        io::Write::flush(&mut f)?;
        drop(f);
        fs::rename(&tmp, &dst)?;
    }
    Ok(())
}

/// Warn (not error) for each known file whose SHA-1 differs. Returns the count of mismatches.
/// Only the American release's files are known, so other versions are not checked.
pub fn check_hashes(out: &Path) -> usize {
    let other = |boot: Vec<u8>| !boot.starts_with(b"GYQE01");
    if fs::read(out.join("sys/boot.bin")).is_ok_and(other) {
        return 0;
    }
    let mut bad = 0;
    for (rel, want) in KNOWN_SHA1 {
        match fs::read(out.join(rel)) {
            Ok(d) => {
                let got = sha1_hex(&d);
                if got != want {
                    eprintln!("warning: {rel} SHA-1 is {got}, expected {want} (not the vanilla GYQE01 Rev 0 file)");
                    bad += 1;
                }
            }
            Err(e) => {
                eprintln!("warning: could not read {rel} to check it: {e}");
                bad += 1;
            }
        }
    }
    bad
}

/// Decompress the three RELs of `OUT/files/aaaa.dat` to `OUT/files/{menus,game,debug}.rel`.
pub fn write_rels(out: &Path) -> Result<()> {
    let dol = fs::read(out.join("sys/main.dol")).context("reading sys/main.dol")?;
    let aaaa_dat = fs::read(out.join("files/aaaa.dat")).context("reading files/aaaa.dat")?;
    let table = layout::rel_table_va(&dol).unwrap_or(aaaa::REL_TABLE_VA);
    let rels = aaaa::read_rels_at(&dol, &aaaa_dat, table)?;
    for (name, data) in aaaa::REL_NAMES.iter().zip(rels) {
        let p = out.join(format!("files/{name}.rel"));
        fs::write(&p, data).with_context(|| format!("writing {}", p.display()))?;
        println!("Wrote {}", p.display());
    }
    Ok(())
}

/// Extract `disc` into `out`. With `code_only`, only sys/ and the files the
/// build reads (CODE_FILES, then the RELs) are written; `build-disc` then
/// takes the other files from the disc image itself.
pub fn extract(disc: &Path, out: &Path, code_only: bool) -> Result<()> {
    if disc.is_dir() {
        if !is_extracted_dir(disc) {
            bail!(
                "{} is a folder but has no sys/main.dol and files/",
                disc.display()
            );
        }
        fs::create_dir_all(out)?;
        let same = fs::canonicalize(disc)? == fs::canonicalize(out)?;
        if !same {
            println!("Copying {} to {}", disc.display(), out.display());
            copy_tree(&disc.join("sys"), &out.join("sys"))?;
            if code_only {
                fs::create_dir_all(out.join("files"))?;
                for f in CODE_FILES {
                    fs::copy(disc.join("files").join(f), out.join("files").join(f))
                        .with_context(|| format!("copying files/{f}"))?;
                }
            } else {
                copy_tree(&disc.join("files"), &out.join("files"))?;
            }
        }
    } else if disc.is_file() {
        fs::create_dir_all(out)?;
        extract_image(disc, out, code_only)?;
    } else {
        bail!("{} does not exist", disc.display());
    }
    write_rels(out)?;
    check_hashes(out);
    Ok(())
}

/// The vanilla disc a build starts from: an extracted folder, or a disc image
/// read in place (any format nod reads).
pub struct OrigDisc {
    pub source: OrigSource,
    pub entries: Vec<fst::Entry>,
    /// (FST index, path under files/)
    pub files: Vec<(usize, String)>,
}

pub enum OrigSource {
    /// Canonical path of an extracted folder.
    Dir(PathBuf),
    /// A disc image, with its sys/ files read into memory.
    Image {
        path: PathBuf,
        boot: Vec<u8>,
        bi2: Vec<u8>,
        apploader: Vec<u8>,
        dol: Vec<u8>,
    },
}

impl OrigDisc {
    /// `p` is an extracted folder (as written by `extract`) or a disc image.
    pub fn open(p: &Path) -> Result<Self> {
        if p.is_file() {
            return Self::open_image(p);
        }
        let dir = fs::canonicalize(p).with_context(|| format!("{} not found", p.display()))?;
        for f in SYS_FILES {
            if !dir.join("sys").join(f).is_file() {
                bail!(
                    "{} is missing sys/{f}; run `mssbtool extract` first",
                    dir.display()
                );
            }
        }
        let entries = fst::parse(&fs::read(dir.join("sys/fst.bin"))?)?;
        let files = fst::files(&entries)?;
        Ok(OrigDisc {
            source: OrigSource::Dir(dir),
            entries,
            files,
        })
    }

    fn open_image(path: &Path) -> Result<Self> {
        let (_disc, mut part) = open_image(path)?;
        let meta = part
            .meta()
            .map_err(|e| anyhow::anyhow!("reading disc metadata: {e}"))?;
        let entries = fst::parse(&meta.raw_fst)?;
        let files = fst::files(&entries)?;
        Ok(OrigDisc {
            source: OrigSource::Image {
                path: path.to_path_buf(),
                boot: meta.raw_boot.to_vec(),
                bi2: meta.raw_bi2.to_vec(),
                apploader: meta.raw_apploader.to_vec(),
                dol: meta.raw_dol.to_vec(),
            },
            entries,
            files,
        })
    }

    /// The data partition of an image source (None for a folder).
    pub fn partition(&self) -> Result<Option<Box<dyn nod::PartitionBase>>> {
        match &self.source {
            OrigSource::Dir(_) => Ok(None),
            OrigSource::Image { path, .. } => Ok(Some(open_image(path)?.1)),
        }
    }
}
