//! Checks the game and index code against the Python reference.
//!
//! The reference is written by `make_game_vectors.py` (kept outside the repo).
//! Set `MSSB_VECTORS` to its `vectors/` folder. Without it every test returns
//! early, so CI skips them.
//!
//! The tests use the retail ISO, the mssb-mods checkout, a compressed copy of
//! the ISO, and the shipped index. None of that data is in the repo.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use mssb_core::disc::sha1_hex;
use mssb_core::game::{find_archive, Game};
use mssb_core::index::{self, Entry};
use serde_json::Value;

/// The reference folder, or `None` when `MSSB_VECTORS` is unset.
fn vectors() -> Option<PathBuf> {
    std::env::var_os("MSSB_VECTORS")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// Reads one reference file as JSON.
fn load(dir: &Path, name: &str) -> Value {
    let text = fs::read_to_string(dir.join(name))
        .unwrap_or_else(|e| panic!("reading {name} from MSSB_VECTORS: {e}"));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("parsing {name}: {e}"))
}

/// The `input` path a reference was made from.
fn input(v: &Value) -> PathBuf {
    PathBuf::from(v["input"].as_str().expect("input path"))
}

/// The reference's `files` as a sorted map of sizes.
fn files_of(v: &Value) -> BTreeMap<String, u64> {
    v["files"]
        .as_object()
        .map(|m| {
            m.iter()
                .map(|(k, s)| (k.clone(), s.as_u64().expect("file size")))
                .collect()
        })
        .unwrap_or_default()
}

/// Checks each file the reference hashed: the Rust read must have the same length and SHA-1.
fn check_reads(g: &Game, v: &Value) {
    let reads = v["reads"].as_object().expect("reads");
    for (rel, want) in reads {
        let data = g
            .read_file(rel)
            .unwrap_or_else(|| panic!("read_file({rel}) gave None"));
        assert_eq!(
            data.len() as u64,
            want["size"].as_u64().unwrap(),
            "size of {rel}"
        );
        assert_eq!(
            sha1_hex(&data),
            want["sha1"].as_str().unwrap(),
            "sha1 of {rel}"
        );
    }
}

/// Checks the archive pieces the reference hashed.
fn check_archive(g: &Game, v: &Value) {
    let arc = find_archive(Some(g)).expect("find_archive");
    let want = &v["archive"];
    assert_eq!(arc.size, want["size"].as_u64().unwrap(), "archive size");
    assert_eq!(
        arc.source.as_str(),
        want["source"].as_str().unwrap(),
        "archive source"
    );
    for (off, piece) in want["pieces"].as_object().unwrap() {
        let off: u64 = off.parse().unwrap();
        let len = piece["length"].as_u64().unwrap();
        let data = arc.read(off, len).expect("archive read");
        assert_eq!(
            sha1_hex(&data),
            piece["sha1"].as_str().unwrap(),
            "archive piece at {off:#x}"
        );
    }
}

#[test]
fn iso_describe_matches_python() {
    let Some(dir) = vectors() else { return };
    let v = load(&dir, "game_iso.json");
    let g = Game::detect(Some(&input(&v)), None);
    assert_eq!(g.describe(), v["describe"]);
}

#[test]
fn iso_files_reads_and_archive_match_python() {
    let Some(dir) = vectors() else { return };
    let v = load(&dir, "game_iso.json");
    let g = Game::detect(Some(&input(&v)), None);
    let files: BTreeMap<String, u64> = g.list_files("").expect("list_files");
    assert_eq!(files, files_of(&v));
    check_reads(&g, &v);
    check_archive(&g, &v);
    // a prefix narrows the list the same way Python's does
    let snd = g.list_files("snd/").expect("list_files");
    assert!(snd.keys().all(|k| k.starts_with("snd/")) && !snd.is_empty());
}

#[test]
fn compressed_copy_gives_the_same_files_as_the_iso() {
    let Some(dir) = vectors() else { return };
    let iso_ref = load(&dir, "game_iso.json");
    let ciso_ref = load(&dir, "game_ciso_python.json");
    let ciso = input(&ciso_ref);
    if !ciso.is_file() {
        return; // the compressed copy is not on this machine
    }
    let g = Game::detect(Some(&ciso), None);
    assert!(g.ok(), "the compressed image should open: {}", g.problem);
    assert_eq!(g.describe()["archive_source"], "iso");
    // the compressed image reads through nod, so `file` has no plain byte range
    assert!(g.file("aaaa.dat").is_none());
    let files = g.list_files("").expect("list_files");
    assert_eq!(files, files_of(&iso_ref));
    check_reads(&g, &iso_ref);
    check_archive(&g, &iso_ref);
}

#[test]
fn mods_checkout_matches_python_apart_from_the_image() {
    let Some(dir) = vectors() else { return };
    let v = load(&dir, "game_mods.json");
    let path = input(&v);
    if !path.is_dir() {
        return;
    }
    let g = Game::detect(Some(&path), None);
    let mut have = g.describe();
    let want = &v["describe"];
    // The checkout's disc_path.txt names the compressed copy. Python does not
    // accept .ciso, so it reports no image; this port does, and reports it.
    assert_eq!(
        have["iso"],
        "C:\\Users\\15165\\Downloads\\Mario Superstar Baseball (USA).ciso"
    );
    assert_eq!(have["archive_source"], "iso");
    for key in ["iso", "archive", "archive_source"] {
        have.as_object_mut().unwrap().remove(key);
    }
    let mut want = want.clone();
    for key in ["iso", "archive", "archive_source"] {
        want.as_object_mut().unwrap().remove(key);
    }
    assert_eq!(have, want);
    // every file Python lists is listed here with the same size; the extra
    // entries are the compressed image's own files, which Python cannot see
    let ours = g.list_files("").expect("list_files");
    for (rel, size) in files_of(&v) {
        assert_eq!(ours.get(&rel), Some(&size), "{rel}");
    }
    for (rel, want) in v["reads"].as_object().unwrap() {
        let data = g.read_file(rel).expect("read_file");
        assert_eq!(
            sha1_hex(&data),
            want["sha1"].as_str().unwrap(),
            "sha1 of {rel}"
        );
    }
}

#[test]
fn shipped_index_entries_match_python() {
    let Some(dir) = vectors() else { return };
    let v = load(&dir, "index.json");
    let path = PathBuf::from(v["path"].as_str().unwrap());
    let entries = index::load_index(&path).expect("load_index");
    let ours: Vec<Value> = entries
        .iter()
        .map(|e| serde_json::to_value(e).expect("entry to json"))
        .collect();
    let want = v["entries"].as_array().expect("entries");
    assert_eq!(ours.len(), want.len(), "entry count");
    for (i, (a, b)) in ours.iter().zip(want).enumerate() {
        assert_eq!(a, b, "entry {i}");
    }
    assert_eq!(index::load_meta(&path), *v["meta"].as_object().unwrap());
}

#[test]
fn save_index_round_trips_and_leaves_a_file_for_python() {
    let Some(dir) = vectors() else { return };
    let v = load(&dir, "index.json");
    let path = PathBuf::from(v["path"].as_str().unwrap());
    let entries: Vec<Entry> = index::load_index(&path).expect("load_index");
    let meta = v["meta"].as_object().unwrap().clone();
    // written where make_game_vectors' check reads it back in Python
    let out = dir.join("rust_save_index.json");
    index::save_index(&entries, &out, Some(&meta)).expect("save_index");
    let again = index::load_index(&out).expect("reload");
    assert_eq!(again, entries);
    assert_eq!(index::load_meta(&out), meta);
}

#[test]
fn index_path_is_the_shipped_index() {
    let Some(dir) = vectors() else { return };
    let v = load(&dir, "index.json");
    let shipped = PathBuf::from(v["path"].as_str().unwrap());
    if shipped.exists() {
        assert_eq!(index::index_path_for(None), shipped);
    }
}

#[test]
fn describe_keys_are_python_keys() {
    // not a reference check: the key set must not drift from Python's describe()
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
