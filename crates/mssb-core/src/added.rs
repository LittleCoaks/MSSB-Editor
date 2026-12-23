//! Files a mod adds to the game, in a decomp folder's `added/`.
//!
//! Each has a description, `added/tex/my_logo.toml`, which gives it the name
//! `tex/my_logo` and says what it holds:
//!
//! ```toml
//! file = "my_logo.dat"                 # beside the description, in the game's format
//! ```
//!
//! or
//!
//! ```toml
//! copy = "stadium/mario_stadium.dat"   # one of the game's own files, by its path in assets/
//! ```
//!
//! A `[GYQJ01]` table replaces those lines for that release. `compress = false` stores a
//! `file` as it is, for code that streams it from the disc.
//!
//! The game finds a file by a 16-byte record in its code (see [`crate::assets`]). C code
//! gets the record from a macro in `build/<ID>/include/added_assets.h`, which
//! [`write_header`] writes before the code is compiled. The macro holds a marker made from
//! the file's name ([`marker`]). Once the code is linked, [`patch`] writes the real record
//! over each marker, so changing a file doesn't compile anything again.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

use anyhow::{bail, Context, Result};
use sha1::{Digest, Sha1};

use crate::assets;
use crate::versions;

pub const FOLDER: &str = "added";
pub const HEADER: &str = "added_assets.h";

/// How every marker starts. No record starts like this: a record's first two bytes are zero.
const MAGIC: [u8; 8] = [0xAD, 0xDE, 0xDA, 0x55, 0xE7, 0x5E, 0xC0, 0xDE];

/// The LZSS settings nearly all of the game's own files have.
pub const LOOKBACK: u32 = 11;
pub const REPEAT: u32 = 4;

/// What an added file holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// A file in the game's format.
    File { path: PathBuf, compress: bool },
    /// One of the game's files, by its path in assets/, as the original disc has it.
    Copy(String),
}

/// A file a mod adds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Added {
    /// `tex/my_logo`
    pub name: String,
    /// Its description.
    pub toml: PathBuf,
    pub source: Source,
}

impl Added {
    pub fn macro_name(&self) -> String {
        macro_name(&self.name)
    }
}

/// The C name of an added file: mssb-dtk's rule for its own (tools/gen_assets_h.py), with a
/// prefix of its own so that a later name there can't be the same.
pub fn macro_name(name: &str) -> String {
    let words: Vec<_> = name
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    format!("ADDED_ASSET_{}", words.join("_").to_ascii_uppercase())
}

/// Checks a name such as `tex/my_logo`.
pub fn check_name(name: &str) -> Result<()> {
    let ok = |part: &str| {
        part.bytes().any(|b| b.is_ascii_alphanumeric())
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    };
    if !name.split('/').all(ok) {
        bail!("{name:?} can't be a name: use letters, digits, _ and -, with / between folders");
    }
    Ok(())
}

/// The folder's added files for the release `base`, by name. None without an `added/` folder.
pub fn load(root: &Path, base: &str) -> Result<Option<Vec<Added>>> {
    let dir = root.join(FOLDER);
    if !dir.is_dir() {
        return Ok(None);
    }
    let mut found = Vec::new();
    descriptions(&dir, "", &mut found)?;
    let mut out: Vec<Added> = Vec::new();
    let mut macros: BTreeMap<String, String> = BTreeMap::new();
    for (name, toml) in found {
        let shown = format!("{FOLDER}/{name}.toml");
        check_name(&name).with_context(|| shown.clone())?;
        if let Some(other) = macros.insert(macro_name(&name), name.clone()) {
            bail!(
                "{FOLDER}/{other}.toml and {shown} would both be {} in C: rename one of them",
                macro_name(&name)
            );
        }
        let text = fs::read_to_string(&toml).with_context(|| format!("reading {shown}"))?;
        let source = parse(&text, base, toml.parent().unwrap_or(&dir))
            .with_context(|| format!("{shown} can't be used"))?;
        out.push(Added { name, toml, source });
    }
    Ok(Some(out))
}

/// The .toml files under `dir`, by the name each gives: (`tex/my_logo`, its path), sorted.
fn descriptions(dir: &Path, before: &str, out: &mut Vec<(String, PathBuf)>) -> Result<()> {
    let list = fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))?;
    let mut paths = list
        .map(|e| Ok(e?.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    paths.sort();
    for p in paths {
        let file = p.file_name().unwrap_or_default().to_string_lossy();
        if file.starts_with('.') {
            continue;
        }
        if p.is_dir() {
            descriptions(&p, &format!("{before}{file}/"), out)?;
        } else if let Some(stem) = file.strip_suffix(".toml") {
            out.push((format!("{before}{stem}"), p.clone()));
        }
    }
    Ok(())
}

fn parse(text: &str, base: &str, beside: &Path) -> Result<Source> {
    // Notepad can put a byte-order mark at the start
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let doc: toml::Table = text.parse()?;
    let is_release = |k: &str| versions::retail_by_id(k).is_some();
    let own = match doc.get(base) {
        Some(toml::Value::Table(t)) => t,
        Some(_) => bail!("{base} has to be a table: [{base}]"),
        None => &doc,
    };
    // a line that is skipped would give the game something else than the mod asks for
    let known = |k: &str| matches!(k, "file" | "copy" | "compress");
    let mut keys = doc.keys().filter(|k| !is_release(k)).chain(own.keys());
    if let Some(k) = keys.find(|k| !known(k) && !is_release(k)) {
        bail!("this version of the editor doesn't know {k:?}");
    }
    let string = |key: &str| match own.get(key) {
        None => Ok(None),
        Some(toml::Value::String(s)) if !s.is_empty() => Ok(Some(s.as_str())),
        Some(_) => bail!("{key} has to be text in quotes"),
    };
    let compress = match own.get("compress") {
        None => None,
        Some(toml::Value::Boolean(b)) => Some(*b),
        Some(_) => bail!("compress has to be true or false"),
    };
    match (string("file")?, string("copy")?) {
        (Some(f), None) => {
            let plain = |c: Component| matches!(c, Component::Normal(_));
            if f.contains(['\\', ':']) || !Path::new(f).components().all(plain) {
                bail!("file {f:?} has to be beside the description or in a folder there, with / between folders");
            }
            Ok(Source::File {
                path: beside.join(f),
                compress: compress.unwrap_or(true),
            })
        }
        (None, Some(_)) if compress.is_some() => {
            bail!("a copy is stored the way the game's own file is: remove the compress line")
        }
        (None, Some(c)) => Ok(Source::Copy(c.to_string())),
        (None, None) => {
            bail!("it has to say file = \"...\" or copy = \"...\"")
        }
        (Some(_), Some(_)) => bail!("it can't have both file and copy"),
    }
}

/// The four words C code holds in place of the file's record until the code is linked.
pub fn marker(name: &str) -> [u8; 16] {
    let mut m = [0; 16];
    m[..8].copy_from_slice(&MAGIC);
    m[8..].copy_from_slice(&Sha1::digest(name.as_bytes())[..8]);
    m
}

fn header(list: &[Added]) -> String {
    let mut s = String::from(
        "#ifndef _ADDED_ASSETS_H\n#define _ADDED_ASSETS_H\n\n\
         /*\n \
         * Written by MSSB Editor from the folder's added/. Don't edit it.\n \
         *\n \
         * One macro per added file, used like the ASSET_ ones in main/file/assets.h:\n \
         *     MatchFileDescriptor f = { ADDED_ASSET_TEX_MY_LOGO };\n \
         * The words are a marker. Building with MSSB Editor or `mssbtool decomp build`\n \
         * writes the file's record over it; ninja on its own does not.\n \
         */\n\n",
    );
    for a in list {
        let m = marker(&a.name);
        let words: Vec<_> = m.chunks(4).map(|w| format!("0x{}", hex(w))).collect();
        s.push_str(&format!(
            "#define {} {} /* {} */\n",
            a.macro_name(),
            words.join(", "),
            a.name
        ));
    }
    s.push_str("\n#endif\n");
    s
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02X}")).collect()
}

/// Writes the header into `build`, a release's build folder, and returns its path. It is left
/// alone when it wouldn't change, so ninja compiles nothing again. Without an `added/` folder
/// (`list` is None) there is no header.
pub fn write_header(build: &Path, list: Option<&[Added]>) -> Result<Option<PathBuf>> {
    let path = build.join("include").join(HEADER);
    let Some(list) = list else {
        if path.exists() {
            fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))?;
        }
        return Ok(None);
    };
    assets::write_if_changed(&path, header(list).as_bytes())?;
    Ok(Some(path))
}

/// Per added file, the record that goes over its marker.
pub type Records = BTreeMap<String, [u8; 16]>;

/// Writes the records over the markers in a linked binary, and adds to `counts` how many each
/// file has. An error when a marker is left that belongs to none of them.
pub fn patch(
    bin: &mut [u8],
    records: &Records,
    counts: &mut BTreeMap<String, usize>,
) -> Result<()> {
    let by_marker: BTreeMap<[u8; 16], (&String, &[u8; 16])> = records
        .iter()
        .map(|(name, r)| (marker(name), (name, r)))
        .collect();
    let mut i = 0;
    while i + 16 <= bin.len() {
        // byte by byte: a table of bytes can start anywhere
        if bin[i] != MAGIC[0] || bin[i..i + 8] != MAGIC {
            i += 1;
            continue;
        }
        let Some((name, record)) = by_marker.get(&bin[i..i + 16]) else {
            bail!(
                "the code uses an added file that isn't in {FOLDER}/ any more: \
                 delete the build folder and build again"
            );
        };
        bin[i..i + 16].copy_from_slice(*record);
        *counts.entry(name.to_string()).or_default() += 1;
        i += 16;
    }
    Ok(())
}

const RECORDS: &str = "added_records.txt";
const USES: &str = "added_uses.txt";

/// Saves the records of the last pack in `out`.
pub fn save_records(out: &Path, records: &Records) -> Result<()> {
    let lines = records.iter().map(|(n, r)| format!("{n} {}\n", hex(r)));
    assets::write_if_changed(&out.join(RECORDS), lines.collect::<String>().as_bytes())?;
    Ok(())
}

/// The records [`save_records`] saved.
pub fn read_records(out: &Path) -> Result<Records> {
    let path = out.join(RECORDS);
    let text = fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let line = |l: &str| {
        let (name, h) = l.split_once(' ')?;
        let r = u128::from_str_radix(h, 16).ok()?;
        Some((name.to_string(), r.to_be_bytes()))
    };
    text.lines()
        .map(|l| line(l).with_context(|| format!("{}: can't read {l:?}", path.display())))
        .collect()
}

/// Saves how often the code of the last build uses each file.
pub fn save_uses(build: &Path, uses: &BTreeMap<String, usize>) -> Result<()> {
    let lines = uses.iter().map(|(n, c)| format!("{n} {c}\n"));
    assets::write_if_changed(&build.join(USES), lines.collect::<String>().as_bytes())?;
    Ok(())
}

/// How often the code of the last build uses each file it packed. Empty before a build.
pub fn uses(build: &Path) -> BTreeMap<String, usize> {
    let text = fs::read_to_string(build.join(USES)).unwrap_or_default();
    text.lines()
        .filter_map(|l| {
            let (name, n) = l.split_once(' ')?;
            Some((name.to_string(), n.parse().ok()?))
        })
        .collect()
}

// ------------------------------------------------------------- changes --

/// Refuses a name that can't be used, or that a file already has, also only in C.
fn check_free(root: &Path, name: &str, except: Option<&str>) -> Result<()> {
    check_name(name)?;
    let dir = root.join(FOLDER);
    let mut found = Vec::new();
    if dir.is_dir() {
        descriptions(&dir, "", &mut found)?;
    }
    for (other, _) in found {
        // on Windows and macOS, names that differ in capitals only are the same file
        let same = other.eq_ignore_ascii_case(name);
        if Some(other.as_str()) == except {
            if same {
                bail!("it already has that name");
            }
            continue;
        }
        if same {
            bail!("there is already an added file {other}");
        }
        if macro_name(&other) == macro_name(name) {
            bail!(
                "{name} would have the same name in C as {other}, {}: choose another",
                macro_name(name)
            );
        }
    }
    Ok(())
}

fn toml_of(root: &Path, name: &str) -> PathBuf {
    root.join(FOLDER).join(format!("{name}.toml"))
}

/// Writes a file that isn't there yet.
fn write_new(path: &Path, data: &[u8]) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).with_context(|| format!("making {}", dir.display()))?;
    }
    let f = fs::File::options().write(true).create_new(true).open(path);
    let mut f = f.with_context(|| format!("can't make {}", path.display()))?;
    std::io::Write::write_all(&mut f, data)?;
    Ok(())
}

/// Adds a file in the game's format under a new name.
pub fn create(root: &Path, name: &str, data: &[u8]) -> Result<()> {
    check_free(root, name, None)?;
    if data.is_empty() {
        bail!("the file is empty");
    }
    let toml = toml_of(root, name);
    let file = toml.with_extension("dat");
    write_new(&file, data)?;
    let leaf = file.file_name().unwrap_or_default().to_string_lossy();
    write_new(&toml, format!("file = \"{leaf}\"\n").as_bytes())
}

/// Adds a copy of one of the game's files, by its path in assets/.
pub fn create_copy(root: &Path, name: &str, of: &str) -> Result<()> {
    check_free(root, name, None)?;
    write_new(
        &toml_of(root, name),
        format!("copy = \"{of}\"\n").as_bytes(),
    )
}

/// The files a description names, for every release, as it names them.
fn named_files(toml: &Path) -> Result<Vec<String>> {
    let text = fs::read_to_string(toml).with_context(|| format!("reading {}", toml.display()))?;
    let doc: toml::Table = text.trim_start_matches('\u{FEFF}').parse()?;
    let tables = doc.values().filter_map(|v| v.as_table());
    let mut out: Vec<String> = std::iter::once(&doc)
        .chain(tables)
        .filter_map(|t| Some(t.get("file")?.as_str()?.to_string()))
        .collect();
    out.sort();
    out.dedup();
    Ok(out)
}

/// The files only this description uses, which go where it goes.
fn own_files(root: &Path, name: &str) -> Result<Vec<String>> {
    let toml = toml_of(root, name);
    let beside = |t: &Path, f: &str| t.parent().unwrap_or(root).join(f);
    let mut all = Vec::new();
    descriptions(&root.join(FOLDER), "", &mut all)?;
    let mut others = Vec::new();
    for (_, t) in all.iter().filter(|(n, _)| n != name) {
        others.extend(named_files(t)?.iter().map(|f| beside(t, f)));
    }
    let mut mine = named_files(&toml)?;
    mine.retain(|f| {
        let p = beside(&toml, f);
        p.is_file() && !others.contains(&p)
    });
    Ok(mine)
}

/// Gives an added file another name. Its data moves with it, under the new name when it had
/// the old one.
pub fn rename(root: &Path, name: &str, new: &str) -> Result<()> {
    check_free(root, new, Some(name))?;
    let (from, to) = (toml_of(root, name), toml_of(root, new));
    if !from.is_file() {
        bail!("there is no added file {name}");
    }
    let mut text = fs::read_to_string(&from)?;
    let stem = |n: &str| n.rsplit('/').next().unwrap_or(n).to_string();
    let same_folder = from.parent() == to.parent();
    let mut moves = Vec::new();
    for f in own_files(root, name)? {
        let base = f.rsplit('/').next().unwrap_or(&f);
        let renamed = match base.strip_prefix(&stem(name)) {
            Some(rest) if rest.starts_with('.') => {
                format!("{}{}{rest}", &f[..f.len() - base.len()], stem(new))
            }
            _ => f.clone(),
        };
        if same_folder && renamed == f {
            continue;
        }
        if renamed != f {
            let (old, new) = (format!("\"{f}\""), format!("\"{renamed}\""));
            if !text.contains(&old) {
                bail!("{FOLDER}/{name}.toml has to be renamed by hand: its file line isn't in plain quotes");
            }
            text = text.replace(&old, &new);
        }
        let at = |t: &Path, f: &str| t.parent().unwrap_or(root).join(f);
        moves.push((at(&from, &f), at(&to, &renamed)));
    }
    if !same_folder {
        // a file shared with another description stays, so this one couldn't find it
        let moved = own_files(root, name)?;
        if let Some(f) = named_files(&from)?.iter().find(|f| !moved.contains(f)) {
            bail!(
                "another added file uses {f} too, or it isn't there: keep the folder in the name"
            );
        }
    }
    for (_, to) in &moves {
        if to.exists() {
            bail!("{} is already there", to.display());
        }
    }
    let mut done: Vec<&(PathBuf, PathBuf)> = Vec::new();
    let mut go = || -> Result<()> {
        for m in &moves {
            if let Some(dir) = m.1.parent() {
                fs::create_dir_all(dir)?;
            }
            fs::rename(&m.0, &m.1).with_context(|| format!("moving {}", m.0.display()))?;
            done.push(m);
        }
        write_new(&to, text.as_bytes())
    };
    if let Err(e) = go() {
        for (from, to) in done {
            let _ = fs::rename(to, from);
        }
        return Err(e);
    }
    fs::remove_file(&from).with_context(|| format!("removing {}", from.display()))?;
    forget_empty(root, &from);
    Ok(())
}

/// The files [`remove`] deletes, by their paths in the decomp folder.
pub fn files_of(root: &Path, name: &str) -> Result<Vec<String>> {
    let toml = format!("{FOLDER}/{name}.toml");
    let dir = toml.rsplit_once('/').map_or("", |(d, _)| d).to_string();
    let mut out = vec![toml];
    let own = own_files(root, name)?;
    out.extend(own.iter().map(|f| format!("{dir}/{f}")));
    Ok(out)
}

/// Deletes an added file: its description, and the data no other description uses.
pub fn remove(root: &Path, name: &str) -> Result<()> {
    let files = files_of(root, name)?;
    // the description last: without it nothing says what the rest is
    for f in files.iter().rev() {
        let p = root.join(f);
        fs::remove_file(&p).with_context(|| format!("removing {}", p.display()))?;
    }
    forget_empty(root, &toml_of(root, name));
    Ok(())
}

/// Removes the folders in added/ that a file left empty. added/ itself stays, so that C code
/// that includes the header still finds one.
fn forget_empty(root: &Path, file: &Path) {
    let top = root.join(FOLDER);
    let mut dir = file.parent();
    while let Some(d) = dir.filter(|d| *d != top && d.starts_with(&top)) {
        // fails when something is in it
        if fs::remove_dir(d).is_err() {
            break;
        }
        dir = d.parent();
    }
}

/// Where the folder's own code uses a C name: `src/main/a.c:12`.
pub fn used_in(root: &Path, c_name: &str) -> Vec<String> {
    fn walk(dir: &Path, shown: &str, c_name: &str, out: &mut Vec<String>) {
        let Ok(list) = fs::read_dir(dir) else { return };
        let mut paths: Vec<_> = list.flatten().map(|e| e.path()).collect();
        paths.sort();
        for p in paths {
            let shown = format!(
                "{shown}/{}",
                p.file_name().unwrap_or_default().to_string_lossy()
            );
            if p.is_dir() {
                walk(&p, &shown, c_name, out);
                continue;
            }
            let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
            if !matches!(ext, "c" | "h" | "cpp" | "hpp" | "inc") {
                continue;
            }
            let Ok(data) = fs::read(&p) else { continue };
            for (n, line) in String::from_utf8_lossy(&data).lines().enumerate() {
                let mut words = line.split(|c: char| !c.is_ascii_alphanumeric() && c != '_');
                if words.any(|w| w == c_name) {
                    out.push(format!("{shown}:{}", n + 1));
                }
            }
        }
    }
    let mut out = Vec::new();
    for d in ["src", "include", "libs"] {
        walk(&root.join(d), d, c_name, &mut out);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str, files: &[(&str, &str)]) -> PathBuf {
        let root = std::env::temp_dir().join(format!("mssb-added-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        for (p, text) in files {
            let p = root.join(p);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, text).unwrap();
        }
        root
    }

    fn get(text: &str, base: &str) -> Result<Source> {
        parse(text, base, Path::new("x"))
    }

    #[test]
    fn c_names_follow_the_decomps_rule() {
        assert_eq!(macro_name("tex/my_logo"), "ADDED_ASSET_TEX_MY_LOGO");
        assert_eq!(macro_name("a--b/c_1_"), "ADDED_ASSET_A_B_C_1");
        assert!(check_name("tex/my-logo_2").is_ok());
        for bad in ["", "/a", "a/", "a//b", "../a", "a b", "a.b", "é", "a/_"] {
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn reads_descriptions() {
        let root = folder(
            "read",
            &[
                ("added/README.md", "hello"),
                (
                    "added/tex/my_logo.toml",
                    "\u{FEFF}file = \"my_logo.dat\"\r\n",
                ),
                ("added/field.toml", "copy = \"stadium/a.dat\""),
            ],
        );
        let list = load(&root, "GYQE01").unwrap().unwrap();
        let names: Vec<_> = list.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["field", "tex/my_logo"]);
        assert_eq!(list[0].source, Source::Copy("stadium/a.dat".into()));
        let path = root.join("added/tex").join("my_logo.dat");
        let compress = true;
        assert_eq!(list[1].source, Source::File { path, compress });
        assert_eq!(load(&root.join("added/tex"), "GYQE01").unwrap(), None);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_release_can_have_lines_of_its_own() {
        let t = "copy = \"a.dat\"\n[GYQJ01]\ncopy = \"b.dat\"\n";
        assert_eq!(get(t, "GYQE01").unwrap(), Source::Copy("a.dat".into()));
        assert_eq!(get(t, "GYQJ01").unwrap(), Source::Copy("b.dat".into()));
        assert_eq!(
            get("copy = \"a.dat\"", "GYQJ01").unwrap(),
            Source::Copy("a.dat".into())
        );
    }

    #[test]
    fn refuses_unclear_descriptions() {
        for bad in [
            "",
            "file = 1",
            "file = \"\"",
            "file = \"a\"\ncopy = \"b\"",
            "file = \"../a\"",
            "file = \"/a\"",
            "file = \"C:/a\"",
            "file = \"a\\\\b\"",
            "file = \"a\"\ncompress = 1",
            "copy = \"a\"\ncompress = false",
            "file = \"a\"\ntextures = [\"b.png\"]",
            "file = \"a\"\n[GYQE01]\nfile = \"b\"\nsounds = 1",
            "file = \"a\"\nGYQE01 = 1",
        ] {
            assert!(get(bad, "GYQE01").is_err(), "{bad}");
        }
    }

    #[test]
    fn refuses_two_names_that_are_one_in_c() {
        let t = "file = \"a.dat\"";
        let root = folder(
            "same",
            &[("added/tex/my-logo.toml", t), ("added/tex/my_logo.toml", t)],
        );
        let e = load(&root, "GYQE01").unwrap_err().to_string();
        assert!(e.contains("my-logo") && e.contains("my_logo.toml"), "{e}");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_header_changes_only_with_the_list() {
        let a = |name: &str| Added {
            name: name.into(),
            toml: PathBuf::new(),
            source: Source::Copy("a".into()),
        };
        let build = folder("header", &[]);
        let path = write_header(&build, Some(&[])).unwrap().unwrap();
        let empty = fs::read_to_string(&path).unwrap();
        assert!(empty.contains("#endif") && !empty.contains("#define ADDED_ASSET_"));
        write_header(&build, Some(&[a("tex/x")])).unwrap();
        let one = fs::read_to_string(&path).unwrap();
        assert!(one.contains("#define ADDED_ASSET_TEX_X 0xADDEDA55, 0xE75EC0DE, 0x"));
        let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
        let f = fs::File::options().write(true).open(&path).unwrap();
        f.set_modified(old).unwrap();
        drop(f);
        write_header(&build, Some(&[a("tex/x")])).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), old);
        assert_eq!(write_header(&build, None).unwrap(), None);
        assert!(!path.exists());
        fs::remove_dir_all(&build).unwrap();
    }

    #[test]
    fn patches_every_use_and_nothing_else() {
        let records: Records = [("a".to_string(), [1; 16]), ("b".to_string(), [2; 16])].into();
        let a = marker("a");
        let mut bin = vec![0u8; 200];
        bin[4..20].copy_from_slice(&a);
        bin[33..49].copy_from_slice(&a); // in a table of bytes, not aligned
                                         // parts of a marker that are there by chance
        bin[60..67].copy_from_slice(&MAGIC[..7]);
        bin[80..88].copy_from_slice(&a[8..]);
        bin[192..200].copy_from_slice(&MAGIC); // cut off by the end
        let mut want = bin.clone();
        want[4..20].fill(1);
        want[33..49].fill(1);
        let mut counts = BTreeMap::new();
        patch(&mut bin, &records, &mut counts).unwrap();
        assert!(bin == want);
        assert_eq!(counts, [("a".to_string(), 2)].into());
        // a marker nobody owns
        bin[100..116].copy_from_slice(&marker("gone"));
        assert!(patch(&mut bin, &records, &mut counts).is_err());
    }

    #[test]
    fn records_and_uses_are_kept() {
        let out = folder("keep", &[]);
        let mut r = [0; 16];
        r[2..5].copy_from_slice(&[4, 11, 0x40]);
        let records: Records = [("tex/x".to_string(), r)].into();
        save_records(&out, &records).unwrap();
        assert_eq!(read_records(&out).unwrap(), records);
        assert!(uses(&out).is_empty());
        save_uses(&out, &[("tex/x".to_string(), 0)].into()).unwrap();
        assert_eq!(uses(&out)["tex/x"], 0);
        fs::remove_dir_all(&out).unwrap();
    }

    #[test]
    fn a_file_is_added_renamed_and_removed() {
        let root = folder(
            "changes",
            &[(
                "src/a.c",
                "x\nf = { ADDED_ASSET_TEX_LOGO };\ng = ADDED_ASSET_TEX_LOGO_2;",
            )],
        );
        create(&root, "tex/logo", b"data").unwrap();
        create_copy(&root, "park", "stadium/a.dat").unwrap();
        assert!(create(&root, "tex/Logo", b"data").is_err());
        assert!(create(&root, "tex-logo", b"data").is_err());
        assert!(create(&root, "../x", b"data").is_err());
        assert_eq!(used_in(&root, "ADDED_ASSET_TEX_LOGO"), ["src/a.c:2"]);

        rename(&root, "tex/logo", "ui/new").unwrap();
        assert!(!root.join("added/tex").exists());
        let names = |r: &Path| -> Vec<(String, Source)> {
            let list = load(r, "GYQE01").unwrap().unwrap();
            list.into_iter().map(|a| (a.name, a.source)).collect()
        };
        let file = Source::File {
            path: root.join("added/ui/new.dat"),
            compress: true,
        };
        assert_eq!(
            names(&root),
            [
                ("park".into(), Source::Copy("stadium/a.dat".into())),
                ("ui/new".into(), file)
            ]
        );
        assert_eq!(fs::read(root.join("added/ui/new.dat")).unwrap(), b"data");
        assert!(rename(&root, "ui/new", "park").is_err());
        assert!(rename(&root, "ui/new", "ui/new").is_err());

        let gone = ["added/ui/new.toml", "added/ui/new.dat"];
        assert_eq!(files_of(&root, "ui/new").unwrap(), gone);
        remove(&root, "ui/new").unwrap();
        remove(&root, "park").unwrap();
        assert!(names(&root).is_empty() && !root.join("added/ui").exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn data_two_descriptions_share_stays() {
        let root = folder(
            "shared",
            &[
                (
                    "added/a.toml",
                    "file = \"both.dat\"\n[GYQJ01]\nfile = \"a.jp.dat\"",
                ),
                ("added/b.toml", "file = \"both.dat\""),
                ("added/both.dat", "1"),
                ("added/a.jp.dat", "2"),
            ],
        );
        assert!(rename(&root, "a", "x/a").is_err());
        rename(&root, "a", "c").unwrap();
        assert!(root.join("added/c.jp.dat").is_file());
        assert_eq!(
            files_of(&root, "c").unwrap(),
            ["added/c.toml", "added/c.jp.dat"]
        );
        remove(&root, "c").unwrap();
        assert!(root.join("added/both.dat").is_file());
        assert!(load(&root, "GYQE01").unwrap().unwrap().len() == 1);
        fs::remove_dir_all(&root).unwrap();
    }
}
