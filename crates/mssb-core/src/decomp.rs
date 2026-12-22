//! Building a copy of mssb-dtk, the game's decomp.
//!
//! mssb-dtk builds only the code: main.dol and the RELs, with `configure.py`
//! and ninja. This module does the rest: it extracts the disc into the folder
//! ([`extract`]), runs that build and packs the ISO ([`build`]). A decomp folder
//! with a `build.py` of its own does both itself, and `playtest` runs that.
//!
//! Everything written here is in folders mssb-dtk's git ignores: `orig/`,
//! `assets/` and `build/`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};
use sha1::{Digest, Sha1};

use crate::assets::ArchiveReader;
use crate::game::GAME_ID;
use crate::playtest::{find_on_path, python_command, run_logged, Built};
use crate::{assets, builddisc, disc, modtoml, pack};

/// The SHA-1 of the unmodified disc's assets, as [`assets_sha1`] works it out.
const ASSETS_SHA1: &str = "375f4a05af4f6e035f8628184a2a376e6addf45b";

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
    fn new(root: &Path) -> Paths {
        let config = root.join("config").join(GAME_ID);
        let orig = root.join("orig").join(GAME_ID);
        Paths {
            manifest: config.join("assets.txt"),
            sha1s: config.join("build.sha1"),
            assets: root.join("assets"),
            asset_hashes: orig.join("assets.sha1"),
            disc_path: orig.join("disc_path.txt"),
            out: root.join("build").join(GAME_ID),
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

/// Puts the game's files into the decomp folder at `root`: what the build reads
/// in `orig/`, and the assets in `assets/`. Files already changed in `assets/`
/// are kept. The disc has to be an unmodified copy of the version the folder builds.
pub fn extract(root: &Path, image: &Path, log: &mut dyn FnMut(&str)) -> Result<()> {
    let p = Paths::new(root);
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
        for (name, sha) in &want {
            let f = scratch.join(place_on_disc(name));
            if sha1_of(&f)? != *sha {
                bail!(
                    "{} is not an unmodified copy of the American release ({GAME_ID}): \
                     its {name} is different",
                    image.display()
                );
            }
        }
        log("Checking the assets");
        // what is extracted is what Restore goes back to, so it has to be the original
        let sha = assets_sha1(&image)?;
        if sha != ASSETS_SHA1 {
            bail!(
                "{} is not an unmodified copy of the American release ({GAME_ID}): \
                 its assets are different ({sha})",
                image.display()
            );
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

/// Compiles the code in `root`, packs it with the changed assets, and writes the ISO.
pub fn build(root: &Path, log: &mut dyn FnMut(&str)) -> Result<Built> {
    let p = Paths::new(root);
    let want = p.original_sha1s()?;
    let image = p.disc()?;
    let header = modtoml::read(root, GAME_ID)?;
    let configure =
        fs::read_to_string(root.join("configure.py")).context("reading configure.py")?;
    if !configure.contains("--build-file") {
        bail!(
            "this copy of mssb-dtk is too old to build a mod: update it from ProjectRio/mssb-dtk"
        );
    }
    let py = python_command()?;
    let python = || {
        let mut c = Command::new(&py.program);
        c.args(&py.args).current_dir(root);
        c
    };
    let mut ninja = ninja_command(&python)?;

    // A ninja file of its own, so a plain `ninja` still checks the build
    // against the original. configure.py runs every time: it finds new files.
    let ninja_file = format!("build/{GAME_ID}/mod.ninja");
    let mut c = python();
    c.args(["configure.py", "--version", GAME_ID, "--non-matching"]);
    c.args(["--build-file", &ninja_file]);
    let code = run_logged(c, log)?;
    if code != 0 {
        bail!("configure.py failed (exit code {code}); its output says why");
    }
    ninja.args(["-f", &ninja_file]).current_dir(root);
    let code = run_logged(ninja, log)?;
    if code != 0 {
        bail!("the code didn't build (exit code {code}); the output says why");
    }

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
    assets::pack(
        &image,
        &p.manifest,
        &p.assets,
        &p.asset_hashes,
        &packed_assets,
    )?;
    log("Packing the code");
    pack::pack(&pack::Options {
        dol: p.out.join("main.dol"),
        elf: p.out.join("main.elf"),
        rels: RELS
            .iter()
            .map(|r| format!("{r}={}", p.rel(r).display()))
            .collect(),
        out: packed.clone(),
        records: Some(packed_assets.join("records.txt")),
    })?;
    log(&match &header {
        Some(h) => format!("Writing the ISO with the game ID {}", h.game_id),
        None => "Writing the ISO".to_string(),
    });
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

#[cfg(test)]
mod tests {
    use super::*;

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
    fn a_wrong_disc_leaves_the_folder_alone() {
        let root = folder("wrong");
        let bad = root.join("not-a-disc.iso");
        fs::write(&bad, b"nothing").unwrap();
        assert!(extract(&root, &bad, &mut |_| {}).is_err());
        assert!(!root.join("orig").exists());
        assert!(!root.join("assets").exists());
        assert!(!root.join("build").join(GAME_ID).join("disc").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn building_says_what_is_missing() {
        let root = folder("missing");
        let err = |r: &Path| build(r, &mut |_| {}).unwrap_err().to_string();
        assert!(err(&root).contains("choose your disc image"));
        let orig = root.join("orig").join(GAME_ID);
        fs::create_dir_all(&orig).unwrap();
        fs::write(orig.join("disc_path.txt"), "gone.iso\n").unwrap();
        assert!(err(&root).contains("any more"));
        fs::write(orig.join("gone.iso"), b"").unwrap();
        assert!(err(&root).contains("too old"));
        fs::write(root.join("mod.toml"), "game_id = \"mine\"\n").unwrap();
        let e = format!("{:#}", build(&root, &mut |_| {}).unwrap_err());
        assert!(
            e.contains("mod.toml") && e.contains("six characters"),
            "{e}"
        );
        let _ = fs::remove_dir_all(&root);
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
}
