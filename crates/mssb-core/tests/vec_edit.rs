//! Checks edit.rs, clone.rs and project.rs against Python's edit sequence.
//!
//! `MSSB_VECTORS=<folder>` names the output of `edit-vectors/make_edit_vectors.py`:
//! `base/` (an extracted game folder), `mods/` (an mssb-mods checkout copy),
//! `inputs/` (the replacement payloads and PNGs), `project_paths.json` and
//! `expected.json` (every step's result and the hashes of every file after it).
//!
//! The test copies `base/` and `mods/` to a scratch folder and runs the same
//! steps in the same order. After each step it compares the result and every
//! file's hash with Python's. It returns early when the variable is unset, so
//! CI skips it. Nothing is written under the vectors folder.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::Result;
use mssb_core::clone::Cloner;
use mssb_core::edit::{is_edit_error, Editor};
use mssb_core::formats;
use mssb_core::game::Game;
use mssb_core::index::{load_index, Entry, FLAG_COMPRESSED};
use mssb_core::layout::{use_layout, Layout};
use mssb_core::lzss;
use mssb_core::project::{editor_for, Project};
use mssb_core::texedit;
use serde_json::{json, Map, Value};
use sha1::{Digest, Sha1};

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn sha1_file(p: &Path) -> std::io::Result<String> {
    let mut f = File::open(p)?;
    let mut h = Sha1::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex(&h.finalize()))
}

/// Python's `json.dumps(obj, sort_keys=True, separators=(",", ":"))` for ASCII data.
fn canonical(v: &Value) -> String {
    match v {
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .iter()
                .map(|k| {
                    format!(
                        "{}:{}",
                        serde_json::to_string(k).expect("key"),
                        canonical(&m[*k])
                    )
                })
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        Value::Array(a) => {
            let parts: Vec<String> = a.iter().map(canonical).collect();
            format!("[{}]", parts.join(","))
        }
        other => serde_json::to_string(other).expect("scalar"),
    }
}

fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, String>) -> std::io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let p = entry?.path();
        if p.is_dir() {
            walk(root, &p, out)?;
        } else if p.is_file() {
            let rel = p
                .strip_prefix(root)
                .expect("under the root")
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            let hash = if p.extension().is_some_and(|e| e == "json") {
                let v: Value = serde_json::from_slice(&fs::read(&p)?).expect("JSON file");
                format!("json:{}", hex(&Sha1::digest(canonical(&v).as_bytes())))
            } else {
                sha1_file(&p)?
            };
            out.insert(rel, hash);
        }
    }
    Ok(())
}

/// `{relative path: hash}` for the files under `root` (or under the listed subfolders), sorted.
fn snapshot(root: &Path, subdirs: Option<&[&str]>) -> std::io::Result<Map<String, Value>> {
    let tops: Vec<PathBuf> = match subdirs {
        None => vec![root.to_path_buf()],
        Some(list) => list.iter().map(|s| root.join(s)).collect(),
    };
    let mut out = BTreeMap::new();
    for top in tops {
        if top.exists() {
            walk(root, &top, &mut out)?;
        }
    }
    Ok(out
        .into_iter()
        .map(|(k, v)| (k, Value::String(v)))
        .collect())
}

fn copy_dir(src: &Path, dst: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dst)?;
    for e in fs::read_dir(src)? {
        let e = e?;
        let to = dst.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy_dir(&e.path(), &to)?;
        } else {
            fs::copy(e.path(), &to)?;
        }
    }
    Ok(())
}

/// Compares each step with the expected record, in order.
struct Checks<'a> {
    steps: &'a [Value],
    next: usize,
}

impl Checks<'_> {
    fn step(&mut self, name: &str, result: Result<Value>, root: &Path, subdirs: Option<&[&str]>) {
        let got = match result {
            Ok(v) => v,
            Err(e) => {
                assert!(is_edit_error(&e), "{name}: not an EditError: {e:#}");
                json!({"error": e.to_string()})
            }
        };
        let want = self
            .steps
            .get(self.next)
            .unwrap_or_else(|| panic!("no expected step for {name}"));
        self.next += 1;
        assert_eq!(want["step"], name, "step order");
        assert_eq!(got, want["result"], "{name}: result");
        let files = snapshot(root, subdirs).expect("snapshot");
        let want_files = want["files"].as_object().expect("files");
        let mut bad: Vec<String> = Vec::new();
        for (k, v) in &files {
            if want_files.get(k) != Some(v) {
                bad.push(k.clone());
            }
        }
        for k in want_files.keys() {
            if !files.contains_key(k) {
                bad.push(k.clone());
            }
        }
        assert!(bad.is_empty(), "{name}: files differ from Python: {bad:?}");
    }
}

/// The data of an entry as the game reads it: decompressed, or the stored bytes.
fn data_of(archive: &Path, e: &Entry) -> Result<Vec<u8>> {
    let mut f = File::open(archive)?;
    let mut raw = Vec::new();
    std::io::Seek::seek(&mut f, std::io::SeekFrom::Start(e.offset))?;
    std::io::Read::take(&mut f, e.disc_size).read_to_end(&mut raw)?;
    if e.flags == FLAG_COMPRESSED {
        let (out, _) = lzss::decompress_ex(
            &raw,
            e.lookback_bits,
            e.repeat_bits,
            Some(e.size as usize),
            1 << 28,
            false,
        )?;
        return Ok(out);
    }
    raw.truncate(e.size as usize);
    Ok(raw)
}

fn replace_on(game: &Game, e: &mut Entry, data: &[u8]) -> Result<Value> {
    let mut ed = Editor::new(game)?;
    Ok(serde_json::to_value(ed.replace(e, data)?)?)
}

fn restore_on(game: &Game, e: &mut Entry) -> Result<Value> {
    let mut ed = Editor::new(game)?;
    ed.restore(e)?;
    Ok(Value::Null)
}

fn texture_on(
    game: &Game,
    archive: &Path,
    e: &mut Entry,
    png: &[u8],
    resize: bool,
) -> Result<Value> {
    let cur = data_of(archive, e)?;
    let fi = formats::identify(&cur)?;
    let (new, _info) = texedit::replace_texture(&cur, &fi, 0, png, resize)?;
    replace_on(game, e, &new)
}

fn clone_on(game: &Game, source: usize, target: usize, copy: bool) -> Result<Value> {
    let mut ed = Editor::new(game)?;
    let r = Cloner::new(&mut ed)?.clone_slot(source, target, copy)?;
    Ok(serde_json::to_value(r)?)
}

fn clone_restore_on(game: &Game, target: usize) -> Result<Value> {
    let mut ed = Editor::new(game)?;
    Cloner::new(&mut ed)?.restore(target)?;
    Ok(Value::Null)
}

fn input(dir: &Path, name: &str) -> Vec<u8> {
    let p = dir.join("inputs").join(name);
    fs::read(&p).unwrap_or_else(|e| panic!("reading {}: {e}", p.display()))
}

/// A project replace (`Some` data) or restore (`None`) of one entry.
fn project_step(
    game: &Game,
    paths: &BTreeMap<u64, String>,
    data: Option<&[u8]>,
    e: &mut Entry,
) -> Result<Value> {
    let proj = Project::new(game, paths.clone())?;
    match data {
        Some(d) => Ok(serde_json::to_value(proj.replace(e, d)?)?),
        None => {
            proj.restore(e)?;
            Ok(Value::Null)
        }
    }
}

#[test]
fn edit_matches_python() {
    let Some(vectors) = std::env::var_os("MSSB_VECTORS").map(PathBuf::from) else {
        return;
    };
    use_layout(&Layout::us());
    let expected: Value =
        serde_json::from_slice(&fs::read(vectors.join("expected.json")).expect("expected.json"))
            .expect("expected.json is JSON");
    let repo_index = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../index/GYQE01.json");
    let mut by_id: BTreeMap<u64, Entry> = load_index(&repo_index)
        .expect("index/GYQE01.json")
        .into_iter()
        .map(|e| (e.id, e))
        .collect();
    let paths_json: Value = serde_json::from_slice(
        &fs::read(vectors.join("project_paths.json")).expect("project_paths.json"),
    )
    .expect("project_paths.json is JSON");
    let paths: BTreeMap<u64, String> = paths_json
        .as_object()
        .expect("paths object")
        .iter()
        .map(|(k, v)| {
            (
                k.parse().expect("id"),
                v.as_str().expect("path").to_string(),
            )
        })
        .collect();

    let scratch = std::env::temp_dir().join(format!("mssb-vec-edit-{}", std::process::id()));
    let _ = fs::remove_dir_all(&scratch);
    let game_dir = scratch.join("game");
    let mods_dir = scratch.join("mods");
    copy_dir(&vectors.join("base"), &game_dir).expect("copy base");
    copy_dir(&vectors.join("mods"), &mods_dir).expect("copy mods");
    let archive = game_dir.join("files").join("ZZZZ.dat");
    let game = Game::detect(Some(&game_dir), None);
    assert!(game.writable(), "scratch game folder is not writable");

    let clone_target = expected["clone_target"].as_u64().expect("clone_target") as usize;
    let proj_ids = &expected["project"];
    let plain_id = proj_ids["plain"].as_u64().expect("plain");
    let aram_id = proj_ids["aram"].as_u64().expect("aram");
    let unlisted_id = proj_ids["unlisted"].as_u64().expect("unlisted");

    let game_steps = expected["game_steps"]
        .as_array()
        .expect("game_steps")
        .clone();
    let project_steps = expected["project_steps"]
        .as_array()
        .expect("project_steps")
        .clone();
    let png_native = input(&vectors, "tex_native.png");
    let png_resized = input(&vectors, "tex_resized.png");

    let mut g = Checks {
        steps: &game_steps,
        next: 0,
    };
    g.step("start", Ok(Value::Null), &game_dir, None);
    let (a, b, c, d, e0) = (5u64, 8u64, 7u64, 2168u64, 0u64);
    macro_rules! ent {
        ($i:expr) => {
            by_id.get_mut(&$i).expect("entry")
        };
    }
    g.step(
        "replace A small (compressed, in place)",
        replace_on(&game, ent!(a), &input(&vectors, "in_a_small.bin")),
        &game_dir,
        None,
    );
    g.step(
        "replace A large (compressed, appended)",
        replace_on(&game, ent!(a), &input(&vectors, "in_a_large.bin")),
        &game_dir,
        None,
    );
    g.step(
        "replace B small (game.rel ref, in place)",
        replace_on(&game, ent!(b), &input(&vectors, "in_b_small.bin")),
        &game_dir,
        None,
    );
    g.step(
        "replace C small (stored, game+menus refs)",
        replace_on(&game, ent!(c), &input(&vectors, "in_c_small.bin")),
        &game_dir,
        None,
    );
    g.step(
        "replace C large (stored, appended)",
        replace_on(&game, ent!(c), &input(&vectors, "in_c_large.bin")),
        &game_dir,
        None,
    );
    g.step(
        "replace D large (ARAM, refused)",
        replace_on(&game, ent!(d), &input(&vectors, "in_d_large.bin")),
        &game_dir,
        None,
    );
    g.step(
        "replace D small (ARAM, in place)",
        replace_on(&game, ent!(d), &input(&vectors, "in_d_small.bin")),
        &game_dir,
        None,
    );
    g.step(
        "texture 0 of E native size",
        texture_on(&game, &archive, ent!(e0), &png_native, false),
        &game_dir,
        None,
    );
    g.step(
        "texture 0 of E resized 2x",
        texture_on(&game, &archive, ent!(e0), &png_resized, true),
        &game_dir,
        None,
    );
    g.step("restore E", restore_on(&game, ent!(e0)), &game_dir, None);
    g.step("restore C", restore_on(&game, ent!(c)), &game_dir, None);
    g.step("restore B", restore_on(&game, ent!(b)), &game_dir, None);
    g.step("restore A", restore_on(&game, ent!(a)), &game_dir, None);
    g.step(
        "restore A again (nothing to restore)",
        restore_on(&game, ent!(a)),
        &game_dir,
        None,
    );
    g.step("restore D", restore_on(&game, ent!(d)), &game_dir, None);
    g.step(
        "clone 2 onto target (copy)",
        clone_on(&game, 2, clone_target, true),
        &game_dir,
        None,
    );
    g.step(
        "clone onto an existing clone (refused)",
        clone_on(&game, 0, clone_target, true),
        &game_dir,
        None,
    );
    g.step(
        "replace B small while cloned",
        replace_on(&game, ent!(b), &input(&vectors, "in_b_small.bin")),
        &game_dir,
        None,
    );
    g.step(
        "restore B while cloned",
        restore_on(&game, ent!(b)),
        &game_dir,
        None,
    );
    g.step(
        "restore clone target",
        clone_restore_on(&game, clone_target),
        &game_dir,
        None,
    );
    g.step(
        "clone 2 onto target (share)",
        clone_on(&game, 2, clone_target, false),
        &game_dir,
        None,
    );
    g.step(
        "restore clone target after share",
        clone_restore_on(&game, clone_target),
        &game_dir,
        None,
    );
    g.step(
        "clone onto itself (refused)",
        clone_on(&game, 2, 2, true),
        &game_dir,
        None,
    );
    g.step(
        "clone slot out of range (refused)",
        clone_on(&game, 0, 99, true),
        &game_dir,
        None,
    );
    g.step(
        "restore a slot that is not a clone",
        clone_restore_on(&game, clone_target),
        &game_dir,
        None,
    );
    assert_eq!(g.next, game_steps.len(), "every game step ran");

    // --- project mode on the checkout copy ---
    let project_subdirs = ["assets", "orig/GYQE01/editor_backup"];
    let mods_game = Game::detect(Some(&mods_dir), None);
    let mut p = Checks {
        steps: &project_steps,
        next: 0,
    };
    let plain_data_small = input(&vectors, "proj_plain_small.bin");
    let plain_data_big = input(&vectors, "proj_plain_big.bin");
    let aram_small = input(&vectors, "proj_aram_small.bin");
    let aram_big = input(&vectors, "proj_aram_big.bin");
    let unlisted = input(&vectors, "proj_unlisted.bin");
    let modified = |paths: &BTreeMap<u64, String>| -> Result<Value> {
        let proj = Project::new(&mods_game, paths.clone())?;
        Ok(json!(proj.modified_ids()?))
    };

    let disc = Editor::new(&mods_game).map(|_| Value::Null);
    p.step(
        "disc editor refuses a checkout",
        disc,
        &mods_dir,
        Some(&project_subdirs),
    );
    let r = project_step(&mods_game, &paths, Some(&plain_data_small), ent!(plain_id));
    p.step(
        "replace plain file small",
        r,
        &mods_dir,
        Some(&project_subdirs),
    );
    p.step(
        "modified ids after replace",
        modified(&paths),
        &mods_dir,
        Some(&project_subdirs),
    );
    let r = project_step(&mods_game, &paths, Some(&plain_data_big), ent!(plain_id));
    p.step(
        "replace plain file big",
        r,
        &mods_dir,
        Some(&project_subdirs),
    );
    let r = project_step(&mods_game, &paths, None, ent!(plain_id));
    p.step("restore plain file", r, &mods_dir, Some(&project_subdirs));
    let r = project_step(&mods_game, &paths, Some(&aram_small), ent!(aram_id));
    p.step(
        "replace ARAM file with its own bytes",
        r,
        &mods_dir,
        Some(&project_subdirs),
    );
    let r = project_step(&mods_game, &paths, Some(&aram_big), ent!(aram_id));
    p.step(
        "replace ARAM file too big (refused)",
        r,
        &mods_dir,
        Some(&project_subdirs),
    );
    let r = project_step(&mods_game, &paths, None, ent!(aram_id));
    p.step("restore ARAM file", r, &mods_dir, Some(&project_subdirs));
    let r = project_step(&mods_game, &paths, Some(&unlisted), ent!(unlisted_id));
    p.step(
        "replace unlisted file (refused)",
        r,
        &mods_dir,
        Some(&project_subdirs),
    );
    p.step(
        "modified ids",
        modified(&paths),
        &mods_dir,
        Some(&project_subdirs),
    );
    assert_eq!(p.next, project_steps.len(), "every project step ran");

    // editor_for picks the project for a checkout (the disc editor for a folder)
    assert!(matches!(
        editor_for(&mods_game, paths.clone()).expect("editor_for"),
        mssb_core::project::Editing::Project(_)
    ));

    let _ = fs::remove_dir_all(&scratch);
}
