//! Building a copy of mssb-dtk, the game's decomp.
//!
//! mssb-dtk builds only the code: main.dol and the RELs, with `configure.py`
//! and ninja. This module does the rest: it extracts the disc into the folder
//! ([`extract`]), runs that build and packs the ISO ([`build`]). A decomp folder
//! with a `build.py` of its own does both itself, and `playtest` runs that.
//!
//! One copy can build several releases of the game ([`RELEASES`]). Each keeps its own
//! files: `orig/<ID>`, `build/<ID>`, and `assets/` for the American release or
//! `assets_<ID>/` for another.
//!
//! Everything written here is in folders mssb-dtk's git ignores: `orig/`, the assets
//! folders and `build/`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};
use sha1::{Digest, Sha1};

use crate::added::Added;
use crate::assets::ArchiveReader;
use crate::playtest::{find_on_path, python_command, run_logged, Built};
use crate::{added, assets, builddisc, cver, disc, modtoml, pack};

/// A release of the game that a decomp folder can be opened as.
#[derive(Debug, PartialEq, Eq)]
pub struct Release {
    /// Its game ID, which is also its name in mssb-dtk.
    pub key: &'static str,
    /// "American".
    pub word: &'static str,
    /// The SHA-1 of the unmodified disc's assets, as [`assets_sha1`] works it out.
    assets_sha1: &'static str,
}

/// The releases the editor can build, the usual one first.
pub static RELEASES: [Release; 3] = [
    Release {
        key: "GYQE01",
        word: "American",
        assets_sha1: "375f4a05af4f6e035f8628184a2a376e6addf45b",
    },
    Release {
        key: "GYQJ01",
        word: "Japanese",
        assets_sha1: "2f0b97bc298b817613c6df0f3a1727981b7c95d4",
    },
    Release {
        key: "GYQP01",
        word: "European",
        assets_sha1: "46019226411df8ac2778072559b7c645edd4094c",
    },
];

/// The release with this ID.
pub fn release(key: &str) -> Result<&'static Release> {
    RELEASES.iter().find(|r| r.key == key).with_context(|| {
        let known: Vec<_> = RELEASES.iter().map(|r| r.key).collect();
        format!(
            "{key} can't be built from here: choose {}",
            known.join(" or ")
        )
    })
}

/// The releases the folder at `root` has what it takes to build.
pub fn releases(root: &Path) -> Vec<&'static Release> {
    // a build.py of the folder's own makes one ISO, the American release's
    let n = if has_own_build(root) {
        1
    } else {
        RELEASES.len()
    };
    let config = root.join("config");
    RELEASES[..n]
        .iter()
        .filter(|r| config.join(r.key).join("assets.txt").is_file())
        .collect()
}

/// Whether the release's disc has been extracted into the folder.
pub fn extracted(root: &Path, r: &Release) -> bool {
    let hashes = root.join("orig").join(r.key).join("assets.sha1");
    hashes.is_file() && root.join(assets_dir(r)).is_dir()
}

/// The folder a release's assets are in.
pub fn assets_dir(r: &Release) -> String {
    if r.key == RELEASES[0].key {
        "assets".to_string()
    } else {
        format!("assets_{}", r.key)
    }
}

const RELS: [&str; 3] = ["menus", "game", "debug"];

/// True when the folder builds its own ISO with a `build.py`.
pub fn has_own_build(root: &Path) -> bool {
    root.join("build.py").is_file()
}

/// Where the files of a decomp folder are.
struct Paths {
    manifest: PathBuf,
    sha1s: PathBuf,
    orig: PathBuf,
    assets: PathBuf,
    asset_hashes: PathBuf,
    disc_path: PathBuf,
    out: PathBuf,
}

impl Paths {
    fn new(root: &Path, r: &Release) -> Paths {
        let config = root.join("config").join(r.key);
        let orig = root.join("orig").join(r.key);
        Paths {
            manifest: config.join("assets.txt"),
            sha1s: config.join("build.sha1"),
            assets: root.join(assets_dir(r)),
            asset_hashes: orig.join("assets.sha1"),
            disc_path: orig.join("disc_path.txt"),
            out: root.join("build").join(r.key),
            orig,
        }
    }

    /// The original SHA-1 of each file the build makes, by file name.
    fn original_sha1s(&self) -> Result<BTreeMap<String, String>> {
        let text = fs::read_to_string(&self.sha1s)
            .with_context(|| format!("reading {}", self.sha1s.display()))?;
        let mut out = BTreeMap::new();
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            let mut words = line.split_whitespace();
            let (Some(sha), Some(path)) = (words.next(), words.next()) else {
                bail!("{}: can't read {line:?}", self.sha1s.display());
            };
            let name = path.rsplit('/').next().unwrap_or(path);
            out.insert(name.to_string(), sha.to_ascii_lowercase());
        }
        for name in ["main.dol", "menus.rel", "game.rel", "debug.rel"] {
            if !out.contains_key(name) {
                bail!("{} doesn't list {name}", self.sha1s.display());
            }
        }
        Ok(out)
    }

    fn rel(&self, name: &str) -> PathBuf {
        self.out.join(name).join(format!("{name}.rel"))
    }

    /// The disc the folder was extracted from.
    fn disc(&self) -> Result<PathBuf> {
        let again = "choose your disc image again in Game and settings";
        let text = fs::read_to_string(&self.disc_path)
            .map_err(|_| anyhow::anyhow!("the disc isn't extracted into this folder: {again}"))?;
        let saved = PathBuf::from(text.trim());
        let path = if saved.is_absolute() {
            saved
        } else {
            self.orig.join(saved)
        };
        if !path.exists() {
            bail!(
                "your disc image isn't at {} any more: {again}",
                path.display()
            );
        }
        Ok(path)
    }
}

/// Where an extracted disc has the original of a built file.
fn place_on_disc(name: &str) -> String {
    if name.ends_with(".dol") {
        format!("sys/{name}")
    } else {
        format!("files/{name}")
    }
}

fn sha1_of(p: &Path) -> Result<String> {
    Ok(disc::sha1_hex(
        &fs::read(p).with_context(|| format!("reading {}", p.display()))?,
    ))
}

/// One SHA-1 over ZZZZ.dat and the disc's loose files (its music).
fn assets_sha1(image: &Path) -> Result<String> {
    let mut names = assets::plain_disc_files(image)?;
    names.push(assets::ARCHIVE.to_string());
    names.sort();
    let mut sha = Sha1::new();
    for name in names {
        let mut f = ArchiveReader::open_file(image, &name)?;
        let mut at = 0;
        while at < f.len {
            let n = (f.len - at).min(8 << 20) as u32;
            sha.update(f.read(at as u32, n)?);
            at += u64::from(n);
        }
    }
    Ok(sha.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Puts a release's files into the decomp folder at `root`: what the build reads
/// in `orig/`, and the assets in its assets folder. Files already changed there
/// are kept. The disc has to be an unmodified copy of that release.
pub fn extract(root: &Path, r: &Release, image: &Path, log: &mut dyn FnMut(&str)) -> Result<()> {
    let p = Paths::new(root, r);
    let want = p.original_sha1s()?;
    if !image.exists() {
        bail!("{} does not exist", image.display());
    }
    let image = std::path::absolute(image)?;
    // into a scratch folder first, so another version's files never reach orig/
    let scratch = p.out.join("disc");
    if scratch.exists() {
        fs::remove_dir_all(&scratch).with_context(|| format!("clearing {}", scratch.display()))?;
    }
    log(&format!("Reading the game's code from {}", image.display()));
    let copied = (|| {
        disc::extract(&image, &scratch, true)
            .with_context(|| format!("{} is not a copy of the game", image.display()))?;
        let not_it = |why: &str| {
            anyhow::anyhow!(
                "{} is not an unmodified copy of the {} release ({}): {why}",
                image.display(),
                r.word,
                r.key
            )
        };
        let boot = fs::read(scratch.join("sys/boot.bin"))?;
        let id = String::from_utf8_lossy(boot.get(..6).unwrap_or_default()).into_owned();
        if let Some(b) = cver::build(&id).filter(|b| b.key != r.key) {
            return Err(not_it(&format!("it is the {} release ({id})", b.word)));
        }
        for (name, sha) in &want {
            let f = scratch.join(place_on_disc(name));
            if sha1_of(&f)? != *sha {
                return Err(not_it(&format!("its {name} is different")));
            }
        }
        log("Checking the assets");
        // what is extracted is what Restore goes back to, so it has to be the original
        let sha = assets_sha1(&image)?;
        if sha != r.assets_sha1 {
            return Err(not_it(&format!("its assets are different ({sha})")));
        }
        disc::copy_tree(&scratch, &p.orig)
    })();
    let _ = fs::remove_dir_all(&scratch);
    copied?;
    log("Extracting the assets");
    assets::extract(&image, &p.manifest, &p.assets, &p.asset_hashes, false)?;
    fs::write(&p.disc_path, format!("{}\n", image.display()))
        .with_context(|| format!("writing {}", p.disc_path.display()))?;
    log("Done");
    Ok(())
}

/// Whether a build would find ninja.
pub(crate) fn has_ninja() -> bool {
    let Ok(py) = python_command() else {
        return find_on_path("ninja").is_some();
    };
    let python = || {
        let mut c = Command::new(&py.program);
        c.args(&py.args);
        c
    };
    ninja_command(&python).is_ok()
}

/// ninja, or the `ninja` package of the Python that runs configure.py.
fn ninja_command(python: &dyn Fn() -> Command) -> Result<Command> {
    if let Some(exe) = find_on_path("ninja") {
        return Ok(Command::new(exe));
    }
    let mut check = python();
    check.args(["-c", "import ninja"]);
    if run_logged(check, &mut |_| {})? != 0 {
        bail!("building needs ninja: run `pip install ninja`");
    }
    let mut c = python();
    c.args(["-m", "ninja"]);
    Ok(c)
}

/// Writes the header that gives C code the folder's added files, for a release, and returns
/// its path. None without an `added/` folder.
pub fn write_header(root: &Path, r: &Release) -> Result<Option<PathBuf>> {
    let list = added::load(root, r.key)?;
    added::write_header(&Paths::new(root, r).out, list.as_deref())
}

/// How often the code of the release's last build uses each added file it packed.
pub fn added_uses(root: &Path, r: &Release) -> BTreeMap<String, usize> {
    added::uses(&Paths::new(root, r).out)
}

/// Whether the ninja file lets all C code include what is in the release's own include folder.
/// Some libraries' code can in any copy of mssb-dtk.
fn finds_header(ninja: &str, r: &Release) -> bool {
    let flag = format!("-i build/{}/include", r.key);
    // a `$` at the end of a line continues it on the next
    let text = ninja.replace('\\', "/").replace("$\r\n", "$\n");
    let whole: Vec<_> = text.split("$\n").map(str::trim_start).collect();
    let whole = whole.concat();
    let mut flags = whole
        .lines()
        .filter(|l| l.trim_start().starts_with("cflags ="));
    flags.all(|l| l.contains(&flag))
}

/// Compiles a release's code in `root`, packs it with the changed assets, and writes the ISO.
pub fn build(root: &Path, r: &Release, log: &mut dyn FnMut(&str)) -> Result<Built> {
    let p = Paths::new(root, r);
    let want = p.original_sha1s()?;
    let image = p.disc()?;
    let header = modtoml::read(root, r.key)?;
    let date = modtoml::build_date(root, r.key)?;
    let configure =
        fs::read_to_string(root.join("configure.py")).context("reading configure.py")?;
    if !configure.contains("--build-file") {
        bail!(
            "this copy of mssb-dtk is too old to build a mod: update it from ProjectRio/mssb-dtk"
        );
    }
    if date.is_some() && !configure.contains("--build-date") {
        bail!(
            "this copy of mssb-dtk is too old for the build_date in {}: \
             update it from ProjectRio/mssb-dtk",
            modtoml::FILE
        );
    }
    let py = python_command()?;
    let python = || {
        let mut c = Command::new(&py.program);
        c.args(&py.args).current_dir(root);
        c
    };
    let ninja = ninja_command(&python)?;

    let list = added::load(root, r.key)?;
    let files = list.as_deref().unwrap_or_default();
    assets::check_added(&p.manifest, &p.asset_hashes, files)?;
    added::write_header(&p.out, list.as_deref())?;

    // A ninja file of its own, so a plain `ninja` still checks the build
    // against the original. configure.py runs every time: it finds new files.
    let ninja_file = format!("build/{}/mod.ninja", r.key);
    let mut c = python();
    c.args(["configure.py", "--version", r.key, "--non-matching"]);
    c.args(["--build-file", &ninja_file]);
    if let Some(d) = &date {
        c.args(["--build-date", d]);
    }
    let code = run_logged(c, log)?;
    if code != 0 {
        bail!("configure.py failed (exit code {code}); its output says why");
    }
    if list.is_some() && !finds_header(&fs::read_to_string(root.join(&ninja_file))?, r) {
        bail!(
            "this copy of mssb-dtk is too old for files in added/: its C code can't find {}. \
             Update it from ProjectRio/mssb-dtk",
            added::HEADER
        );
    }
    let mut run_ninja = |targets: &[String]| -> Result<(i32, Vec<String>)> {
        let mut c = Command::new(ninja.get_program());
        c.args(ninja.get_args()).args(["-f", &ninja_file]);
        c.args(targets).current_dir(root);
        let mut said = Vec::new();
        let code = run_logged(c, &mut |line| {
            said.push(line.to_string());
            log(line);
        })?;
        Ok((code, said))
    };
    let (code, said) = run_ninja(&[])?;
    if code != 0 {
        if let Some(e) = compile_error(&said) {
            bail!("the code didn't build: {e}");
        }
        bail!("the code didn't build (exit code {code}); the output says why");
    }
    // By name, because the build above makes only what the code needs. ninja refuses a file that
    // no step makes, also when an old one is still there.
    let to_make = built_targets(root, files);
    if !to_make.is_empty() {
        let targets: Vec<_> = to_make.iter().map(|(_, t)| t.clone()).collect();
        let (code, said) = run_ninja(&targets)?;
        if code != 0 {
            bail!(not_made(&to_make, &said));
        }
    }
    assets::check_built(files)?;

    let mut differ = Vec::new();
    for (name, sha) in &want {
        let stem = name.trim_end_matches(".rel");
        let f = if name == "main.dol" {
            p.out.join(name)
        } else {
            p.rel(stem)
        };
        if sha1_of(&f)? != *sha {
            differ.push(name.as_str());
        }
    }
    if differ.is_empty() {
        log("The code is the same as the original game's.");
    } else {
        log(&format!("Changed code: {}", differ.join(", ")));
    }

    let packed_assets = p.out.join("assets");
    let packed = p.out.join("packed");
    log("Packing the changed assets");
    assets::pack_with(
        &image,
        &p.manifest,
        &p.assets,
        &p.asset_hashes,
        &packed_assets,
        files,
    )?;
    log("Packing the code");
    let uses = pack::pack(&pack::Options {
        dol: p.out.join("main.dol"),
        elf: p.out.join("main.elf"),
        rels: RELS
            .iter()
            .map(|r| format!("{r}={}", p.rel(r).display()))
            .collect(),
        out: packed.clone(),
        records: Some(packed_assets.join("records.txt")),
        added: added::read_records(&packed_assets)?,
    })?;
    added::save_uses(&p.out, &uses)?;
    let unused = |a: &&Added| match a.stream() {
        Some(_) => added::used_in(root, &a.macro_name()).is_empty(),
        None => uses.get(&a.name) == Some(&0),
    };
    for a in files.iter().filter(unused) {
        log(&format!(
            "Note: no code uses {} yet. In C it is {}.",
            a.name,
            a.macro_name()
        ));
    }
    log(&match &header {
        Some(h) => format!("Writing the ISO with the game ID {}", h.game_id),
        None => "Writing the ISO".to_string(),
    });
    if header.is_none() && r != &RELEASES[0] && root.join(modtoml::FILE).is_file() {
        log(&format!(
            "{} has no game ID for this release in a [{}] table, so the ISO keeps the original one.",
            modtoml::FILE,
            r.key
        ));
    }
    let iso = p.out.join("mssb.iso");
    // renamed when it is whole, so a failed build leaves the last ISO
    let tmp = p.out.join("mssb.tmp.iso");
    let mut replacements = vec![
        ("sys/main.dol".to_string(), packed.join("main.dol")),
        ("files/aaaa.dat".to_string(), packed.join("aaaa.dat")),
    ];
    replacements.extend(builddisc::read_file_list(
        &packed_assets.join("disc_files.txt"),
    )?);
    let written = builddisc::build_disc(&builddisc::Options {
        orig_dir: image,
        out: tmp.clone(),
        replacements,
        added: files
            .iter()
            .filter_map(|a| a.stream())
            .map(|(on_disc, file)| (on_disc, file.to_path_buf()))
            .collect(),
        patches: vec![(
            "files/ZZZZ.dat".to_string(),
            packed_assets.join("zzzz.patch"),
        )],
        copy: false,
        header,
    });
    let written = written.and_then(|()| {
        fs::rename(&tmp, &iso).with_context(|| {
            format!(
                "can't replace {}: close the game if it is running, then build again",
                iso.display()
            )
        })
    });
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written?;
    let size = fs::metadata(&iso)?.len();
    log(&format!("Wrote {}", iso.display()));
    Ok(Built {
        iso,
        size: Some(size),
    })
}

/// The added files the build makes: each one's name, and its path as ninja knows it.
fn built_targets(root: &Path, files: &[Added]) -> Vec<(String, String)> {
    let target = |p: &Path| {
        let p = p.strip_prefix(root).unwrap_or(p);
        p.to_string_lossy().replace('\\', "/")
    };
    let built = files.iter();
    built
        .filter_map(|a| Some((a.name.clone(), target(a.built()?))))
        .collect()
}

/// Why ninja didn't make them, from what it said.
fn not_made(files: &[(String, String)], said: &[String]) -> String {
    let unknown = said.iter().find(|l| l.contains("unknown target"));
    let file = unknown.and_then(|l| {
        let l = l.replace('\\', "/");
        files.iter().find(|(_, t)| l.contains(&format!("'{t}'")))
    });
    if let Some((name, target)) = file {
        return format!(
            "{}/{name}.toml: no step of the build makes {target}. Add one in configure.py",
            added::FOLDER
        );
    }
    let all: Vec<_> = files.iter().map(|(_, t)| t.as_str()).collect();
    format!(
        "the build couldn't make {}; the output says why",
        all.join(" and ")
    )
}

/// The first error the compiler or the linker reports, in one line: `src/game/a.c, line 12:
/// ';' expected`.
fn compile_error(lines: &[String]) -> Option<String> {
    // every line of the compiler's reports starts with a #
    let text = |i: usize| {
        lines
            .get(i)
            .map_or("", |l| l.trim_start_matches('#').trim())
    };
    let at = (0..lines.len()).find(|&i| text(i).starts_with("Error:"))?;
    let what = (at..at + 3)
        .map(|i| text(i).trim_start_matches("Error:"))
        .find(|t| t.contains(|c: char| c.is_alphanumeric()))?
        .trim();
    let near = |f: &dyn Fn(&str) -> Option<String>| {
        (at.saturating_sub(12)..at).rev().find_map(|i| f(text(i)))
    };
    let file = near(&|t| Some(t.strip_prefix("File:")?.trim().replace('\\', "/")));
    let line = near(&|t| {
        let n = t.split_once(':')?.0;
        (!n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())).then(|| n.to_string())
    });
    Some(match (file, line) {
        (Some(f), Some(n)) => format!("{f}, line {n}: {what}"),
        (Some(f), None) => format!("{f}: {what}"),
        _ => what.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const GAME_ID: &str = RELEASES[0].key;

    fn folder(name: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("mssb-decomp-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let config = root.join("config").join(GAME_ID);
        fs::create_dir_all(&config).unwrap();
        fs::write(root.join("configure.py"), "").unwrap();
        fs::write(config.join("assets.txt"), "").unwrap();
        let sha = "0".repeat(40);
        fs::write(
            config.join("build.sha1"),
            format!(
                "{sha}  build/GYQE01/main.dol\n{sha}  build/GYQE01/menus/menus.rel\n\
                 {sha}  build/GYQE01/game/game.rel\n{sha}  build/GYQE01/debug/debug.rel\n"
            ),
        )
        .unwrap();
        root
    }

    #[test]
    fn a_compile_error_names_its_file_and_line() {
        let say = |t: &str| compile_error(&t.lines().map(str::to_string).collect::<Vec<_>>());
        let compiler = "[3/9] MWCC a.o\n### mwcceppc.exe Compiler:\n#    File: src\\game\\a.c\n\
                        # ---------------\n#      12: int x = 1\n#   Error:         ^\n\
                        #   ';' expected\n#   Too many errors printed";
        assert_eq!(
            say(compiler).unwrap(),
            "src/game/a.c, line 12: ';' expected"
        );
        let linker =
            "### mwldeppc.exe Linker Error:\n#   undefined: 'foo'\n# Referenced from 'bar'";
        assert_eq!(say(linker), None);
        assert_eq!(say("ninja: build stopped"), None);
    }

    #[test]
    fn a_file_the_build_cant_make_is_named() {
        let root = folder("not-made");
        fs::create_dir_all(root.join("added/tex")).unwrap();
        for n in ["font", "icons"] {
            let line = format!("built = \"gen/{n}.dat\"");
            fs::write(root.join(format!("added/tex/{n}.toml")), line).unwrap();
        }
        let list = added::load(&root, GAME_ID).unwrap().unwrap();
        let files = built_targets(&root, &list);
        assert_eq!(files[1].1, "build/GYQE01/gen/icons.dat");
        let say = |t: &str| not_made(&files, &[t.to_string()]);
        let e = say("ninja: error: unknown target 'build/GYQE01/gen/icons.dat', did you mean 'x'?");
        assert!(
            e.starts_with("added/tex/icons.toml: no step") && e.contains("gen/icons.dat"),
            "{e}"
        );
        let e = say("ninja: build stopped: subcommand failed.");
        assert!(e.contains("font.dat and build/GYQE01/gen/icons.dat"), "{e}");
        let _ = fs::remove_dir_all(&root);
    }

    /// Builds in a small folder whose configure.py writes a ninja file with a step for the added
    /// file. The disc image is empty, so a build that gets past ninja stops when it packs.
    #[test]
    fn the_build_makes_an_added_file_and_checks_it() {
        let Ok(py) = python_command() else {
            eprintln!("skipped: no Python");
            return;
        };
        let python = || {
            let mut c = Command::new(&py.program);
            c.args(&py.args);
            c
        };
        if ninja_command(&python).is_err() {
            eprintln!("skipped: no ninja");
            return;
        }
        let root = folder("makes");
        let put = |p: &str, text: &str| {
            let p = root.join(p);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, text).unwrap();
        };
        put("orig/GYQE01/disc_path.txt", "empty.iso\n");
        put("orig/GYQE01/empty.iso", "");
        put("orig/GYQE01/assets.sha1", "");
        put("config/GYQE01/assets.txt", "aram_chunk 0x0\n");
        put("added/font.toml", "built = \"gen/font.dat\"\n");
        put("art.txt", "one");
        put(
            "copy.py",
            "import os, shutil, sys\nos.makedirs(os.path.dirname(sys.argv[2]), exist_ok=True)\n\
             shutil.copyfile(sys.argv[1], sys.argv[2])\n",
        );
        put("nothing.py", "");
        // only the code is a default target, as in mssb-dtk's own ninja file
        let configure = |script: &str, step: bool| {
            let mut text = format!(
                "# --build-file\nimport os, sys\nout = 'build/GYQE01/'\n\
                 os.makedirs(out, exist_ok=True)\nc = f'\"{{sys.executable}}\"'\n\
                 f = open(out + 'mod.ninja', 'w')\n\
                 f.write(f'rule code\\n  command = {{c}} copy.py $in $out\\n')\n\
                 f.write(f'rule font\\n  command = {{c}} {script} $in $out\\n')\n\
                 code = ' '.join(out + n for n in ['main.dol', 'menus/menus.rel', \
                 'game/game.rel', 'debug/debug.rel'])\n\
                 [f.write(f'build {{n}}: code configure.py\\n  \
                 cflags = -i build/GYQE01/include\\n') for n in code.split()]\n\
                 f.write(f'default {{code}}\\n')\n"
            );
            if step {
                text.push_str("f.write(f'build {out}gen/font.dat: font art.txt\\n')\n");
            }
            put("configure.py", &text);
        };
        let run = || {
            let mut log = Vec::new();
            let e = build(&root, &RELEASES[0], &mut |l| log.push(l.to_string())).unwrap_err();
            (format!("{e:#}"), log.join("\n"))
        };
        let font = root.join("build/GYQE01/gen/font.dat");
        let header = root.join("build/GYQE01/include").join(added::HEADER);
        let packing = "Packing the changed assets";

        // the first build: nothing is there, and it isn't missed before ninja has run
        configure("copy.py", true);
        let (e, log) = run();
        assert!(log.contains(packing), "{e}\n{log}");
        assert_eq!(fs::read_to_string(&font).unwrap(), "one");
        let first = fs::read_to_string(&header).unwrap();
        assert!(first.contains("ADDED_ASSET_FONT 0x"));

        // what it is made from changes
        put("art.txt", "another");
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
        let f = fs::File::options()
            .write(true)
            .open(root.join("art.txt"))
            .unwrap();
        f.set_modified(later).unwrap();
        drop(f);
        assert!(run().1.contains(packing));
        assert_eq!(fs::read_to_string(&font).unwrap(), "another");
        assert_eq!(fs::read_to_string(&header).unwrap(), first);

        // no step makes it any more, and the old one isn't used
        configure("copy.py", false);
        let (e, log) = run();
        assert!(
            e.contains("added/font.toml: no step") && e.contains("build/GYQE01/gen/font.dat"),
            "{e}\n{log}"
        );
        assert!(!log.contains(packing));

        // the step runs and makes nothing
        fs::remove_file(&font).unwrap();
        configure("nothing.py", true);
        let (e, log) = run();
        assert!(
            e.contains("added/font.toml: the build didn't make") && e.contains("font.dat"),
            "{e}\n{log}"
        );
        assert!(!log.contains(packing));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_wrong_disc_leaves_the_folder_alone() {
        let root = folder("wrong");
        let bad = root.join("not-a-disc.iso");
        fs::write(&bad, b"nothing").unwrap();
        assert!(extract(&root, &RELEASES[0], &bad, &mut |_| {}).is_err());
        assert!(!root.join("orig").exists());
        assert!(!root.join("assets").exists());
        assert!(!root.join("build").join(GAME_ID).join("disc").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn building_says_what_is_missing() {
        let root = folder("missing");
        let err = |p: &Path| build(p, &RELEASES[0], &mut |_| {}).unwrap_err().to_string();
        assert!(err(&root).contains("choose your disc image"));
        let orig = root.join("orig").join(GAME_ID);
        fs::create_dir_all(&orig).unwrap();
        fs::write(orig.join("disc_path.txt"), "gone.iso\n").unwrap();
        assert!(err(&root).contains("any more"));
        fs::write(orig.join("gone.iso"), b"").unwrap();
        assert!(err(&root).contains("too old"));
        fs::write(root.join("mod.toml"), "game_id = \"mine\"\n").unwrap();
        let e = format!("{:#}", build(&root, &RELEASES[0], &mut |_| {}).unwrap_err());
        assert!(
            e.contains("mod.toml") && e.contains("six characters"),
            "{e}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn knows_whether_c_code_finds_the_header() {
        let r = &RELEASES[0];
        let ok = "  cflags = -i include -i $\n      build/GYQE01/include $\n      -O4\n";
        assert!(finds_header(ok, r));
        assert!(finds_header(
            &ok.replace('\n', "\r\n").replace('/', "\\"),
            r
        ));
        // the assembler's flag, another release's, and only some of the C code
        assert!(!finds_header("  cflags = -I build/GYQE01/include", r));
        assert!(!finds_header(&ok.replace("GYQE01", "GYQJ01"), r));
        assert!(!finds_header(&format!("{ok}  cflags = -i include\n"), r));
    }

    #[test]
    fn a_copy_of_mssb_dtk_is_a_decomp_folder() {
        use crate::game::Game;
        let root = folder("detect");
        let g = Game::detect(Some(&root), None);
        assert!(g.project() && !g.ok() && g.needs_disc());
        // another game's decomp has a configure.py too
        fs::remove_file(root.join("config").join(GAME_ID).join("assets.txt")).unwrap();
        assert!(!Game::detect(Some(&root), None).project());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn each_release_has_files_of_its_own() {
        use crate::game::Game;
        let root = folder("releases");
        let keys = |r: &Path| releases(r).iter().map(|r| r.key).collect::<Vec<_>>();
        assert_eq!(keys(&root), ["GYQE01"]);
        for v in ["GYQJ01", "GYQP01"] {
            fs::create_dir_all(root.join("config").join(v)).unwrap();
            fs::write(root.join("config").join(v).join("assets.txt"), "").unwrap();
        }
        assert_eq!(keys(&root), ["GYQE01", "GYQJ01", "GYQP01"]);
        assert!(release("RELSAB").is_err());

        let jp = release("GYQJ01").unwrap();
        let (a, b) = (Paths::new(&root, &RELEASES[0]), Paths::new(&root, jp));
        assert_eq!(a.assets, root.join("assets"));
        assert_eq!(b.assets, root.join("assets_GYQJ01"));
        assert!(a.orig != b.orig && a.out != b.out && a.manifest != b.manifest);

        fs::create_dir_all(&b.assets).unwrap();
        fs::create_dir_all(&b.orig).unwrap();
        fs::write(&b.asset_hashes, "").unwrap();
        assert!(extracted(&root, jp) && !extracted(&root, &RELEASES[0]));
        let g = Game::detect_as(Some(&root), None, Some("GYQJ01"));
        assert_eq!(g.release.key, "GYQJ01");
        assert_eq!(g.files_dir, Some(b.assets));
        // a release the folder doesn't have falls back to the usual one
        fs::remove_dir_all(root.join("config/GYQP01")).unwrap();
        let g = Game::detect_as(Some(&root), None, Some("GYQP01"));
        assert_eq!(g.release.key, "GYQE01");
        // a folder with a build of its own makes the American release
        fs::write(root.join("build.py"), "").unwrap();
        assert_eq!(keys(&root), ["GYQE01"]);
        let _ = fs::remove_dir_all(&root);
    }
}
