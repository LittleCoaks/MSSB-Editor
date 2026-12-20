//! Checks mp4::write, music::dolinfo and music::tracks against the Python output.
//!
//! Reads the folder named by MSSB_VECTORS. It is made by the Python scripts
//! gen_mp4.py and gen_music.py (not in the repo, they read the retail disc). The
//! test does nothing when the variable is unset.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process;

use mssb_core::mp4;
use mssb_core::music::dolinfo::{self, Dol};
use mssb_core::music::tracks;
use serde_json::{json, Value};
use sha1::{Digest, Sha1};

fn vectors() -> Option<PathBuf> {
    env::var_os("MSSB_VECTORS").map(PathBuf::from)
}

fn read_json(p: &Path) -> Value {
    serde_json::from_slice(&fs::read(p).expect("read cases")).expect("parse cases")
}

/// A path as the Python side wrote it: relative to the vectors folder, with
/// forward slashes.
fn rel(base: &Path, p: &Path) -> String {
    let r = p.strip_prefix(base).unwrap_or(p);
    r.to_string_lossy().replace('\\', "/")
}

fn rel_opt(base: &Path, p: Option<PathBuf>) -> Value {
    match p {
        Some(p) => Value::String(rel(base, &p)),
        None => Value::Null,
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn mp4_matches_python() {
    let Some(v) = vectors() else { return };
    let cases = read_json(&v.join("mp4").join("cases.json"));
    let cases = cases.as_array().expect("cases list");
    let tmp = env::temp_dir().join(format!("mssb-vec-mp4-{}", process::id()));
    let mut bad: Vec<String> = Vec::new();

    for c in cases {
        let name = c["name"].as_str().unwrap();
        let dir = v.join("mp4").join(c["dir"].as_str().unwrap());
        let params = read_json(&dir.join("params.json"));
        let index: Vec<(u64, u64)> = params["index"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| (p[0].as_u64().unwrap(), p[1].as_u64().unwrap()))
            .collect();
        let usec = params["usec"].as_u64().unwrap();
        let width = params["width"].as_u64().unwrap() as u32;
        let height = params["height"].as_u64().unwrap() as u32;

        let out_dir = tmp.join(name);
        fs::create_dir_all(&out_dir).unwrap();
        let dest = out_dir.join("out.mp4");
        let _ = fs::remove_file(&dest);

        let mut progress: Vec<Value> = Vec::new();
        let mut cb = |a: usize, b: usize| progress.push(json!([a, b]));
        let res = mp4::write(
            &dest,
            &dir.join("frames.mjpg"),
            &index,
            usec,
            width,
            height,
            &dir.join("audio.wav"),
            Some(&mut cb),
        );

        let expect = &c["expect"];
        if expect.get("error").is_some() {
            if res.is_ok() {
                bad.push(format!(
                    "{name}: Python raised {}, Rust returned Ok",
                    expect["error"]
                ));
            }
            continue;
        }
        if let Err(e) = res {
            bad.push(format!("{name}: Rust failed: {e:#}"));
            continue;
        }
        let data = fs::read(&dest).unwrap();
        let sha = hex(&Sha1::digest(&data));
        if sha != expect["sha1"].as_str().unwrap() {
            bad.push(format!("{name}: sha1 {sha} != {}", expect["sha1"]));
        }
        if data.len() as u64 != expect["size"].as_u64().unwrap() {
            bad.push(format!("{name}: size {} != {}", data.len(), expect["size"]));
        }
        if Value::Array(progress) != expect["progress"] {
            bad.push(format!("{name}: progress differs"));
        }
    }
    let _ = fs::remove_dir_all(&tmp);
    eprintln!("mp4: checked {} vectors", cases.len());
    assert!(bad.is_empty(), "mismatches:\n{}", bad.join("\n"));
}

#[test]
fn music_matches_python() {
    let Some(v) = vectors() else { return };
    let cases = read_json(&v.join("music").join("cases.json"));
    let cases = cases.as_array().expect("cases list");
    let mut bad: Vec<String> = Vec::new();

    for c in cases {
        let f = c["fn"].as_str().unwrap();
        let expect = &c["expect"];
        let got: Value = match f {
            "find_dol" => {
                let root = v.join(c["root"].as_str().unwrap());
                rel_opt(&v, dolinfo::find_dol(&root))
            }
            "read_table" => {
                let root = v.join(c["root"].as_str().unwrap());
                let t = dolinfo::read_table(&root);
                let mut tracks_map = serde_json::Map::new();
                for (name, info) in &t.tracks {
                    tracks_map.insert(name.clone(), serde_json::to_value(info).unwrap());
                }
                json!({ "tracks": Value::Object(tracks_map), "dol_path": rel_opt(&v, t.dol_path) })
            }
            "find_table" => {
                let bytes = fs::read(
                    v.join(c["dol"].as_str().unwrap())
                        .join("sys")
                        .join("main.dol"),
                );
                let bytes = bytes.unwrap_or_default();
                match Dol::new(&bytes) {
                    None => Value::String("parse_error".into()),
                    Some(dol) => json!(dolinfo::find_table(&dol)),
                }
            }
            "probe" => {
                let bytes = fs::read(
                    v.join(c["dol"].as_str().unwrap())
                        .join("sys")
                        .join("main.dol"),
                )
                .unwrap();
                let dol = Dol::new(&bytes).expect("probe dol parses");
                let rows: Vec<Value> = c["vas"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|va| {
                        let va = va.as_u64().unwrap();
                        serde_json::to_value((
                            dol.offset_of(va),
                            dol.read_u32(va),
                            dol.read_cstr(va, 128),
                            dol.read_cstr(va, 48),
                        ))
                        .unwrap()
                    })
                    .collect();
                Value::Array(rows)
            }
            "gecko" => {
                let root = v.join(c["root"].as_str().unwrap());
                let t = dolinfo::read_table(&root);
                let n = c["new_size"].as_u64().unwrap();
                let mut m = serde_json::Map::new();
                for (name, info) in &t.tracks {
                    m.insert(name.clone(), json!(dolinfo::gecko_for_length(info, n)));
                }
                Value::Object(m)
            }
            "is_valid_root" => json!(tracks::is_valid_root(&v.join(c["root"].as_str().unwrap()))),
            "snd_dir" => {
                let root = v.join(c["root"].as_str().unwrap());
                json!(rel(&v, &tracks::snd_dir(&root)))
            }
            "slot_status" => {
                let root = v.join(c["root"].as_str().unwrap());
                serde_json::to_value(tracks::slot_status(&root)).unwrap()
            }
            "find_root" => {
                let start = v.join(c["start"].as_str().unwrap());
                rel_opt(&v, tracks::find_root(&start))
            }
            "describe" => json!(tracks::describe(c["name"].as_str().unwrap())),
            "category" => json!(tracks::category(c["name"].as_str().unwrap())),
            "constants" => {
                let stock: Vec<Value> = tracks::STOCK_TRACKS
                    .iter()
                    .map(|(a, b)| json!([a, b]))
                    .collect();
                let custom: Vec<Value> = tracks::custom_slots()
                    .iter()
                    .map(|(a, b)| json!([a, b]))
                    .collect();
                json!({ "stock": stock, "custom": custom, "backup_dirname": tracks::BACKUP_DIRNAME })
            }
            other => panic!("unknown vector function {other}"),
        };
        if got != *expect {
            bad.push(format!(
                "{f} {}: rust {got} != python {expect}",
                c.get("root")
                    .or(c.get("dol"))
                    .or(c.get("start"))
                    .or(c.get("name"))
                    .unwrap_or(&Value::Null)
            ));
        }
    }
    eprintln!("music: checked {} vectors", cases.len());
    assert!(bad.is_empty(), "mismatches:\n{}", bad.join("\n"));
}
