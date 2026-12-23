//! `pack`: write aaaa.dat (LZSS-compressed RELs) and a main.dol with a patched relFileTable.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};

use crate::{aaaa, elf};

pub struct Options {
    pub dol: PathBuf,
    pub elf: PathBuf,
    /// `name=path`, one each of menus, game, debug
    pub rels: Vec<String>,
    pub out: PathBuf,
    /// Asset records to rewrite in main.dol and the RELs (`assets pack`'s records.txt)
    pub records: Option<PathBuf>,
    /// The records of the files a mod adds
    pub added: crate::added::Records,
}

/// Returns how often the code uses each added file.
pub fn pack(o: &Options) -> Result<BTreeMap<String, usize>> {
    let records = match &o.records {
        Some(p) => crate::assets::read_records(p)?,
        None => Default::default(),
    };
    let mut counts = BTreeMap::new();
    let mut uses: BTreeMap<String, usize> = o.added.keys().map(|n| (n.clone(), 0)).collect();
    let mut paths: [Option<PathBuf>; aaaa::REL_COUNT] = [None, None, None];
    for r in &o.rels {
        let (name, path) = r
            .split_once('=')
            .with_context(|| format!("--rel expects name=path, got {r:?}"))?;
        let Some(i) = aaaa::REL_NAMES.iter().position(|n| *n == name) else {
            bail!(
                "--rel name must be one of {:?}, got {name:?}",
                aaaa::REL_NAMES
            );
        };
        if paths[i].replace(PathBuf::from(path)).is_some() {
            bail!("--rel {name} given more than once");
        }
    }
    let mut rels: Vec<Vec<u8>> = Vec::new();
    for (i, p) in paths.iter().enumerate() {
        let p = p
            .as_ref()
            .with_context(|| format!("missing --rel {}=<path>", aaaa::REL_NAMES[i]))?;
        let mut rel = fs::read(p).with_context(|| format!("reading {}", p.display()))?;
        crate::assets::apply_records(&mut rel, &records, &mut counts);
        crate::added::patch(&mut rel, &o.added, &mut uses)?;
        rels.push(rel);
    }
    let mut dol = fs::read(&o.dol).with_context(|| format!("reading {}", o.dol.display()))?;
    crate::assets::apply_records(&mut dol, &records, &mut counts);
    crate::added::patch(&mut dol, &o.added, &mut uses)?;
    // a longer ARAM chunk also needs more memory, which the code asks for
    for (old, new) in records.get(crate::assets::CHUNK).into_iter().flatten() {
        let size = |r: &[u8; 12]| u32::from_be_bytes([r[0], r[1], r[2], r[3]]);
        let at = crate::aram::find_size_code(&dol, size(old))?;
        crate::aram::put_size_code(&mut dol, at, size(new));
    }
    for path in records.keys() {
        match counts.get(path) {
            None => bail!("{path}: no record for it found in main.dol or the RELs"),
            Some(n) => println!("{path}: {n} records rewritten"),
        }
    }
    let elf_bytes = fs::read(&o.elf).with_context(|| format!("reading {}", o.elf.display()))?;
    let va = elf::symbol_address(&elf_bytes, "relFileTable")?;
    let va = u32::try_from(va).context("relFileTable address does not fit in 32 bits")?;
    let (out_dol, aaaa_dat) = pack_bytes(dol, [&rels[0], &rels[1], &rels[2]], va)?;
    fs::create_dir_all(&o.out)?;
    write(&o.out.join("aaaa.dat"), &aaaa_dat)?;
    write(&o.out.join("main.dol"), &out_dol)?;
    println!("relFileTable at {va:#x}");
    Ok(uses)
}

fn write(p: &Path, d: &[u8]) -> Result<()> {
    fs::write(p, d).with_context(|| format!("writing {}", p.display()))?;
    println!("Wrote {} ({} bytes)", p.display(), d.len());
    Ok(())
}

/// Returns (patched dol, aaaa.dat).
pub fn pack_bytes(
    mut dol: Vec<u8>,
    rels: [&[u8]; aaaa::REL_COUNT],
    table_va: u32,
) -> Result<(Vec<u8>, Vec<u8>)> {
    let (aaaa_dat, descs) = aaaa::pack(rels)?;
    aaaa::patch_table_at(&mut dol, table_va, &descs)?;
    Ok((dol, aaaa_dat))
}
