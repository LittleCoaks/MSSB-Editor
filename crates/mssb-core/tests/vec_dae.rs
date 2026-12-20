//! Checks dae.rs against the Python backend (zzzzdat/dae.py).
//!
//! Reads the folder named by `MSSB_VECTORS`, written outside this repo by
//! `dae-vectors/gen.py` from the retail disc. Each `cases/case_NNN/` holds the
//! inputs Store passes to `dae.to_dae` (model, texture names, bones, skin
//! weights, banks) and the Python COLLADA text (`expected.xml`). The index is
//! `cases.json`. Floats are strings holding Python's repr(), parsed back to the
//! same f64. The test returns early when the variable is unset, so CI skips it.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use mssb_core::anim::{Bank, Key as Keyframe, OrderedMap, Sequence, Track};
use mssb_core::c3::{Bone, Draw, Key, Mesh, Model};
use mssb_core::dae;
use mssb_core::gltf::RigBank;
use serde_json::Value;

fn float(v: &Value) -> f64 {
    let s = v.as_str().expect("float written as a string");
    s.parse::<f64>()
        .unwrap_or_else(|_| panic!("bad float text {s:?}"))
}

fn float_array<const N: usize>(v: &Value) -> [f64; N] {
    let a = v.as_array().expect("float list");
    assert_eq!(a.len(), N);
    std::array::from_fn(|i| float(&a[i]))
}

fn opt_array<const N: usize>(v: &Value) -> Option<[f64; N]> {
    if v.is_null() {
        None
    } else {
        Some(float_array(v))
    }
}

fn opt_usize(v: &Value) -> Option<usize> {
    v.as_u64().map(|x| x as usize)
}

fn key_of(v: &Value) -> Key {
    let a = v.as_array().expect("vertex key");
    (
        opt_usize(&a[0]),
        opt_usize(&a[1]),
        opt_usize(&a[2]),
        opt_usize(&a[3]),
    )
}

fn model_of(v: &Value) -> Model {
    let meshes = v["meshes"]
        .as_array()
        .expect("meshes")
        .iter()
        .map(|m| {
            let draws = m["draws"]
                .as_array()
                .expect("draws")
                .iter()
                .map(|d| Draw {
                    texture: opt_usize(&d["texture"]),
                    tris: d["tris"]
                        .as_array()
                        .expect("tris")
                        .iter()
                        .map(|t| {
                            let t = t.as_array().expect("triangle");
                            [key_of(&t[0]), key_of(&t[1]), key_of(&t[2])]
                        })
                        .collect(),
                    matrix: d["matrix"].as_array().map(|m| {
                        (
                            m[0].as_u64().unwrap_or(0) as u32,
                            m[1].as_u64().unwrap_or(0) as u32,
                        )
                    }),
                    wrap: d["wrap"].as_u64().unwrap_or(0x11) as u32,
                    overlay: d["overlay"].as_u64().map(|x| x as u32),
                })
                .collect();
            Mesh {
                name: m["name"].as_str().unwrap_or("").to_string(),
                positions: m["positions"]
                    .as_array()
                    .expect("positions")
                    .iter()
                    .map(float_array)
                    .collect(),
                normals: m["normals"]
                    .as_array()
                    .expect("normals")
                    .iter()
                    .map(float_array)
                    .collect(),
                uvs: m["uvs"]
                    .as_array()
                    .expect("uvs")
                    .iter()
                    .map(float_array)
                    .collect(),
                colors: m["colors"]
                    .as_array()
                    .expect("colors")
                    .iter()
                    .map(float_array)
                    .collect(),
                draws,
                tpl_names: m["tpl_names"]
                    .as_array()
                    .expect("tpl_names")
                    .iter()
                    .map(|s| s.as_str().unwrap_or("").to_string())
                    .collect(),
                attach: m["attach"].as_u64().map(|x| x as u16),
            }
        })
        .collect();
    Model { meshes }
}

/// The skeleton as Python's Bone list. `world` stays unset: dae.py works out
/// its own transforms, as the Python does.
fn bones_of(v: &Value) -> Vec<Bone> {
    let Some(a) = v.as_array() else {
        return Vec::new();
    };
    a.iter()
        .map(|b| Bone {
            offset: b["offset"].as_u64().unwrap_or(0) as u32,
            id: b["id"].as_u64().unwrap_or(0) as u16,
            parent: b["parent"].as_u64().unwrap_or(0) as u32,
            geo: b["geo"].as_u64().map(|x| x as u16),
            inherit: b["inherit"].as_bool().unwrap_or(false),
            scale: float_array(&b["scale"]),
            quat: float_array(&b["quat"]),
            trans: float_array(&b["trans"]),
            world: None,
            children: b["children"].as_u64().unwrap_or(0) as u32,
            next: b["next"].as_u64().unwrap_or(0) as u32,
        })
        .collect()
}

fn skin_of(v: &Value) -> Option<OrderedMap<usize, Vec<(u16, f64)>>> {
    let obj = v.as_object()?;
    let mut out = OrderedMap::default();
    for (k, list) in obj {
        let k: usize = k.parse().expect("vertex index");
        let ws = list
            .as_array()
            .expect("weights")
            .iter()
            .map(|p| (p[0].as_u64().unwrap_or(0) as u16, float(&p[1])))
            .collect();
        out.insert(k, ws);
    }
    Some(out)
}

fn bank_of(v: &Value) -> Bank {
    let sequences = v["sequences"]
        .as_array()
        .expect("sequences")
        .iter()
        .map(|s| Sequence {
            name: s["name"].as_str().unwrap_or("").to_string(),
            tracks: s["tracks"]
                .as_array()
                .expect("tracks")
                .iter()
                .map(|t| Track {
                    bone: t["bone"].as_u64().unwrap_or(0) as u16,
                    duration: float(&t["duration"]),
                    quat_step: t["quat_step"].as_bool().unwrap_or(false),
                    trans_step: t["trans_step"].as_bool().unwrap_or(false),
                    keys: t["keys"]
                        .as_array()
                        .expect("keys")
                        .iter()
                        .map(|k| Keyframe {
                            time: float(&k["time"]),
                            quat: opt_array(&k["quat"]),
                            trans: opt_array(&k["trans"]),
                            scale: opt_array(&k["scale"]),
                        })
                        .collect(),
                })
                .collect(),
        })
        .collect();
    Bank {
        sequences,
        skipped: v["skipped"].as_u64().unwrap_or(0) as usize,
    }
}

fn read_json(path: &Path) -> Value {
    let text = fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn vectors_dir() -> Option<PathBuf> {
    std::env::var_os("MSSB_VECTORS").map(PathBuf::from)
}

/// Runs `to_dae` on the inputs saved in one case folder.
fn run_case(dir: &Path) -> String {
    let model = model_of(&read_json(&dir.join("model.json")));
    let names: HashMap<usize, String> = read_json(&dir.join("names.json"))
        .as_object()
        .map(|o| {
            o.iter()
                .map(|(k, v)| {
                    (
                        k.parse().expect("texture index"),
                        v.as_str().unwrap_or("").to_string(),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    let bones = bones_of(&read_json(&dir.join("bones.json")));
    let skin = skin_of(&read_json(&dir.join("skin_weights.json")));
    let banks_json = read_json(&dir.join("banks.json"));
    let banks: Vec<(String, Bank)> = banks_json
        .as_array()
        .map(|a| {
            a.iter()
                .map(|b| {
                    (
                        b["label"].as_str().unwrap_or("").to_string(),
                        bank_of(&b["bank"]),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    let rig_banks: Vec<RigBank> = banks
        .iter()
        .map(|(label, bank)| RigBank {
            label: label.clone(),
            bank,
            key: None,
        })
        .collect();
    dae::to_dae(&model, &names, &bones, skin.as_ref(), &rig_banks)
}

#[test]
fn to_dae_matches_python() {
    let Some(root) = vectors_dir() else {
        eprintln!("MSSB_VECTORS is not set; skipping the dae vectors");
        return;
    };
    let index = read_json(&root.join("cases.json"));
    let cases = index.as_array().expect("case index");
    let mut failures: Vec<String> = Vec::new();
    for case in cases {
        let name = case["dir"].as_str().expect("case dir");
        let dir = root.join("cases").join(name);
        let want = fs::read_to_string(dir.join("expected.xml")).expect("expected.xml");
        let got = run_case(&dir);
        if got != want {
            let at = got
                .bytes()
                .zip(want.bytes())
                .position(|(a, b)| a != b)
                .unwrap_or(got.len().min(want.len()));
            failures.push(format!("{name} ({}) differs at byte {at}", case["kind"]));
        }
    }
    assert!(!cases.is_empty(), "no vectors in {}", root.display());
    assert!(
        failures.is_empty(),
        "{} of {} vectors differ: {:#?}",
        failures.len(),
        cases.len(),
        failures
    );
    eprintln!("dae: {} vectors match Python byte for byte", cases.len());
}
