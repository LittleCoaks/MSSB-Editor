//! Checks layout.rs, catalog.rs, names.rs, stadiums.rs, twins.rs and
//! index::build_index against the Python backend (zzzzdat/layout.py, catalog.py,
//! names.py, stadiums.py, twins.py, descriptors.py).
//!
//! Reads the folder named by `MSSB_VECTORS`, written outside this repo by
//! `layout-vectors/gen.py` from the retail disc and the mssb-dtk copy of the
//! US build:
//!
//! - `discs.json`: per disc, the layout search's result (every field), the DOL's
//!   sha1, the archive size and the disc's path.
//! - `catalog.json`, `names.json`, `stadiums.json`, `twins.json`,
//!   `build_index.json`: outputs over the shipped index, from the retail disc.
//!
//! The test returns early when the variable is unset, so CI skips it.

use std::fs;
use std::path::{Path, PathBuf};

use mssb_core::catalog;
use mssb_core::game::{find_archive, Archive, Game};
use mssb_core::index::{self, Entry};
use mssb_core::layout::{self, Layout};
use mssb_core::lzss;
use mssb_core::names;
use mssb_core::stadiums;
use mssb_core::twins;
use serde_json::{json, Value};

fn vectors() -> Option<PathBuf> {
    match std::env::var_os("MSSB_VECTORS") {
        Some(p) => Some(PathBuf::from(p)),
        None => {
            eprintln!("MSSB_VECTORS not set; skipping");
            None
        }
    }
}

fn read_json(dir: &Path, name: &str) -> Value {
    let text = fs::read_to_string(dir.join(name)).unwrap_or_else(|e| panic!("{name}: {e}"));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{name}: {e}"))
}

fn str_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key]
        .as_str()
        .unwrap_or_else(|| panic!("{key} is not a string"))
}

/// The DOL bytes and the archive of one disc.
fn open_disc(path: &str) -> (Vec<u8>, Archive, Game) {
    let game = Game::detect(Some(Path::new(path)), None);
    let archive = find_archive(Some(&game)).expect("ZZZZ.dat");
    let bins = index::load_binaries(&game, &Layout::us()).expect("binaries");
    let dol = bins
        .into_iter()
        .find(|b| b.module == "dol")
        .expect("main.dol")
        .data;
    (dol, archive, game)
}

/// Store.data: decompressed contents of an entry, from the archive.
fn data_of(archive: &Archive, e: &Entry) -> anyhow::Result<Vec<u8>> {
    let raw = archive.read(e.offset, e.disc_size)?;
    if e.compressed() {
        let (out, _) = lzss::decompress_ex(
            &raw,
            e.lookback_bits,
            e.repeat_bits,
            Some(e.size as usize),
            e.size as usize,
            true,
        )?;
        Ok(out)
    } else {
        Ok(raw[..(e.size as usize).min(raw.len())].to_vec())
    }
}

fn retail_layout(discs: &Value) -> Layout {
    let (dol, archive, _) = open_disc(str_of(&discs["retail"], "path"));
    layout::resolve(
        &dol,
        archive.size,
        Some(&archive),
        str_of(&discs["retail"], "key"),
    )
    .expect("resolve")
}

#[test]
fn layout_search_matches_python_on_every_disc() {
    let Some(dir) = vectors() else { return };
    let discs = read_json(&dir, "discs.json");
    for name in ["retail", "mssb-dtk-orig"] {
        let d = &discs[name];
        if d.get("error").is_some() {
            panic!("the Python run failed for {name}: {}", d["error"]);
        }
        let (dol, archive, _) = open_disc(str_of(d, "path"));
        assert_eq!(
            fmt_sha1(&dol),
            str_of(d, "dol_sha1"),
            "{name}: the DOL is not the one Python read"
        );
        assert_eq!(archive.size, d["archive_size"].as_u64().unwrap(), "{name}");
        let l =
            layout::resolve(&dol, archive.size, Some(&archive), str_of(d, "key")).expect("resolve");
        assert_eq!(
            serde_json::to_value(&l).unwrap(),
            d["layout"],
            "{name}: layout"
        );
        let bad = layout::check(&l);
        let py: Vec<String> = d["check"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect();
        assert_eq!(bad, py, "{name}: check");
        println!(
            "{name}: layout has {} fields, all match",
            d["layout"].as_object().unwrap().len()
        );
    }
}

/// The SHA-1 of a byte string, lowercase hex (as Python's hashlib writes it).
fn fmt_sha1(data: &[u8]) -> String {
    use sha1::{Digest, Sha1};
    Sha1::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[test]
fn catalog_matches_python() {
    let Some(dir) = vectors() else { return };
    let discs = read_json(&dir, "discs.json");
    let retail = retail_layout(&discs);
    layout::use_layout(&retail);
    let index_path = PathBuf::from(str_of(&discs["retail"], "index_path"));
    let entries = index::load_index(&index_path).expect("index");
    let cat = read_json(&dir, "catalog.json");

    let runs = catalog::ref_runs(&entries);
    let py_runs: serde_json::Map<String, Value> = cat["ref_runs"].as_object().unwrap().clone();
    assert_eq!(runs.len(), py_runs.len(), "ref_runs size");
    for (k, v) in &runs {
        assert_eq!(py_runs[k], json!(v), "ref_run {k}");
    }
    let by_id: std::collections::HashMap<u64, &Entry> = entries.iter().map(|e| (e.id, e)).collect();
    for (i, e) in entries.iter().enumerate() {
        let cats = &cat["categorise"][i];
        assert_eq!(cats["id"], json!(e.id));
        assert_eq!(
            cats["category"],
            json!(catalog::categorise(e, None, Some(&runs))),
            "categorise {}",
            e.id
        );
        assert_eq!(
            cat["table_of"][i]["table"],
            json!(catalog::table_of(e, Some(&runs))),
            "table_of {}",
            e.id
        );
        assert_eq!(
            cat["table_of_no_runs"][i]["table"],
            json!(catalog::table_of(e, None)),
            "table_of (no runs) {}",
            e.id
        );
        assert_eq!(
            cat["display_name"][i]["name"],
            json!(catalog::display_name(e, &by_id)),
            "display_name {}",
            e.id
        );
    }
    let built = serde_json::to_value(catalog::build_catalog(&entries)).unwrap();
    assert_eq!(built, cat["build_catalog"], "build_catalog");
    for (k, v) in cat["canonical"].as_object().unwrap() {
        let input = k;
        assert_eq!(*v, json!(catalog::canonical(input)), "canonical {input}");
    }
    println!(
        "catalog: {} entries, {} categories",
        entries.len(),
        built["categories"].as_array().unwrap().len()
    );
    layout::use_layout(&Layout::us());
}

#[test]
fn names_match_python() {
    let Some(dir) = vectors() else { return };
    let discs = read_json(&dir, "discs.json");
    let retail = retail_layout(&discs);
    layout::use_layout(&retail);
    let entries =
        index::load_index(Path::new(str_of(&discs["retail"], "index_path"))).expect("index");
    let py = read_json(&dir, "names.json");

    let editor = names::editor_paths(&entries);
    for (k, v) in py["editor_paths"].as_object().unwrap() {
        let id: u64 = k.parse().unwrap();
        assert_eq!(editor[&id], *v.as_str().unwrap(), "editor_paths {id}");
    }
    let assets = names::asset_paths(&entries).expect("asset_paths");
    for (k, v) in py["asset_paths"].as_object().unwrap() {
        let id: u64 = k.parse().unwrap();
        assert_eq!(assets[&id], *v.as_str().unwrap(), "asset_paths {id}");
    }
    println!(
        "names: {} entries; reference paths matched by asset_paths: {} of {} (editor_paths: {})",
        entries.len(),
        py["reference_path_matches"],
        py["reference_entries"],
        py["reference_path_matches_editor"]
    );
    layout::use_layout(&Layout::us());
}

#[test]
fn stadiums_match_python() {
    let Some(dir) = vectors() else { return };
    let discs = read_json(&dir, "discs.json");
    let retail = retail_layout(&discs);
    layout::use_layout(&retail);
    let entries =
        index::load_index(Path::new(str_of(&discs["retail"], "index_path"))).expect("index");
    let py = read_json(&dir, "stadiums.json");
    assert_eq!(
        serde_json::to_value(stadiums::summary(&entries)).unwrap(),
        py["summary"]
    );
    let ids: Vec<Value> = stadiums::prop_packs(&entries)
        .iter()
        .map(|p| p.map_or(Value::Null, |e| json!(e.id)))
        .collect();
    assert_eq!(Value::Array(ids), py["prop_pack_ids"]);
    layout::use_layout(&Layout::us());
}

#[test]
fn twins_match_python() {
    let Some(dir) = vectors() else { return };
    let discs = read_json(&dir, "discs.json");
    let retail = retail_layout(&discs);
    layout::use_layout(&retail);
    let (_, archive, _) = open_disc(str_of(&discs["retail"], "path"));
    let mut entries =
        index::load_index(Path::new(str_of(&discs["retail"], "index_path"))).expect("index");
    let py = read_json(&dir, "twins.json");

    let data = |e: &Entry| data_of(&archive, e);
    let mut logs: Vec<String> = Vec::new();
    twins::annotate(&data, &mut entries, &mut |m| logs.push(m.to_string()));
    let py_logs: Vec<String> = py["logs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    assert_eq!(logs, py_logs, "annotate log");
    for (e, p) in entries.iter().zip(py["annotate"].as_array().unwrap()) {
        assert_eq!(json!(e.id), p["id"]);
        assert_eq!(json!(e.twin), p["twin"], "twin of {}", e.id);
        assert_eq!(json!(e.tag), p["tag"], "tag of {}", e.id);
    }
    let mut checked = 0;
    for e in entries.iter().filter(|e| e.kind == "anim") {
        let want = &py["sequence_names"][e.id.to_string()];
        let got = twins::sequence_names(&data, &entries, e);
        assert_eq!(json!(got), *want, "sequence_names of {}", e.id);
        checked += 1;
    }
    println!(
        "twins: {} entries annotated, {checked} anim banks' names checked",
        entries.len()
    );
    layout::use_layout(&Layout::us());
}

#[test]
fn build_index_matches_python() {
    let Some(dir) = vectors() else { return };
    let discs = read_json(&dir, "discs.json");
    let retail = retail_layout(&discs);
    let (_, archive, game) = open_disc(str_of(&discs["retail"], "path"));
    let py = read_json(&dir, "build_index.json");
    if let Some(err) = py.get("error") {
        panic!("the Python build_index failed: {err}");
    }
    let built = index::build_index(archive.size, &game, &retail, None).expect("build_index");
    let want = py["entries"].as_array().unwrap();
    assert_eq!(built.len(), want.len(), "entry count");
    for (e, p) in built.iter().zip(want) {
        let got = json!({
            "id": e.id, "offset": e.offset, "disc_size": e.disc_size, "size": e.size,
            "flags": e.flags, "lookback_bits": e.lookback_bits, "repeat_bits": e.repeat_bits,
            "name": e.name, "refs": e.refs, "archive": e.archive,
        });
        assert_eq!(got, *p, "entry {}", e.id);
    }
    println!("build_index: {} entries match", built.len());
}
