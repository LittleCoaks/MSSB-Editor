//! Checks c3.rs and gltf.rs against the Python backend (zzzzdat/c3.py).
//!
//! Reads the folder named by `MSSB_VECTORS`, written outside this repo by
//! `c3-vectors/gen.py` and `c3-vectors/cp932_gen.py` from the retail disc:
//!
//! - `geo/<entry id>.bin`: decompressed bytes of every entry with a GeoPalette.
//!   Each model is hashed in the canonical form of tools/reference.py and
//!   compared with `tests/reference/GYQE01.json` (1,423 hashes).
//! - `glb/case_NNN/`: the inputs Store passes to `c3.to_glb`, the Python glTF
//!   (`expected.glb`) and, for some cases, the Python OBJ text.
//! - `cp932.jsonl`: `c3._cstr` results for byte pairs and random strings.
//!
//! Floats are strings holding Python's repr(), parsed back to the same f64.
//! The test returns early when the variable is unset, so CI skips it.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use mssb_core::anim::{Bank, Key as Keyframe, OrderedMap, Sequence, Track};
use mssb_core::c3::{self, Bone, Draw, Key, Mesh, Model};
use mssb_core::gltf::{self, RigBank};
use serde_json::Value;
use sha1::{Digest, Sha1};

// ----------------------------------------------------------- JSON readers --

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

fn bones_of(v: &Value) -> Option<Vec<Bone>> {
    let a = v.as_array()?;
    let mut bones: Vec<Bone> = a
        .iter()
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
        .collect();
    c3::compute_world(&mut bones);
    Some(bones)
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

/// JSON equality with every number compared as an f64 (the Python side writes
/// ints and floats without telling them apart).
fn same_json(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| same_json(p, q))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, p)| y.get(k).is_some_and(|q| same_json(p, q)))
        }
        _ => a == b,
    }
}

/// (JSON chunk, BIN chunk) of a binary glTF.
fn split_glb(glb: &[u8]) -> (Value, Vec<u8>) {
    assert_eq!(&glb[0..4], b"glTF");
    let jlen = u32::from_le_bytes(glb[12..16].try_into().expect("4 bytes")) as usize;
    assert_eq!(&glb[16..20], b"JSON");
    let json: Value = serde_json::from_slice(&glb[20..20 + jlen]).expect("JSON chunk");
    let bstart = 20 + jlen;
    let blen = u32::from_le_bytes(glb[bstart..bstart + 4].try_into().expect("4 bytes")) as usize;
    assert_eq!(&glb[bstart + 4..bstart + 8], b"BIN\0");
    (json, glb[bstart + 8..bstart + 8 + blen].to_vec())
}

// ---------------------------------------------------- reference hashes --

/// tools/reference.py's `_pack`, for the parts of a model it hashes.
struct Packer(Vec<u8>);

impl Packer {
    fn none(&mut self) {
        self.0.push(b'N');
    }

    fn int(&mut self, v: i64) {
        self.0.push(b'I');
        self.0.extend_from_slice(&v.to_le_bytes());
    }

    fn opt_int(&mut self, v: Option<i64>) {
        match v {
            Some(v) => self.int(v),
            None => self.none(),
        }
    }

    fn float(&mut self, v: f64) {
        self.0.push(b'f');
        self.0.extend_from_slice(&(v as f32).to_le_bytes());
    }

    fn list(&mut self, n: usize) {
        self.0.push(b'L');
        self.0.extend_from_slice(&(n as u32).to_le_bytes());
    }

    fn floats(&mut self, v: &[f64]) {
        self.list(v.len());
        for &x in v {
            self.float(x);
        }
    }
}

/// `_model(m)` of tools/reference.py, packed: [name, positions, normals, uvs,
/// colours, [[texture, wrap, overlay, matrix, tris], ...]] per mesh.
fn model_hash(m: &Model) -> String {
    let mut p = Packer(Vec::new());
    p.list(m.meshes.len());
    for mm in &m.meshes {
        p.list(6);
        let name = mm.name.as_bytes();
        p.0.push(b'S');
        p.0.extend_from_slice(&(name.len() as u32).to_le_bytes());
        p.0.extend_from_slice(name);
        p.list(mm.positions.len());
        for q in &mm.positions {
            p.floats(q);
        }
        p.list(mm.normals.len());
        for q in &mm.normals {
            p.floats(q);
        }
        p.list(mm.uvs.len());
        for q in &mm.uvs {
            p.floats(q);
        }
        p.list(mm.colors.len());
        for q in &mm.colors {
            p.floats(q);
        }
        p.list(mm.draws.len());
        for d in &mm.draws {
            p.list(5);
            p.opt_int(d.texture.map(|t| t as i64));
            p.int(i64::from(d.wrap));
            p.opt_int(d.overlay.map(i64::from));
            match d.matrix {
                Some((a, b)) => {
                    p.list(2);
                    p.int(i64::from(a));
                    p.int(i64::from(b));
                }
                None => p.none(),
            }
            p.list(d.tris.len());
            for tri in &d.tris {
                p.list(3);
                for v in tri {
                    p.list(4);
                    p.opt_int(v.0.map(|x| x as i64));
                    p.opt_int(v.1.map(|x| x as i64));
                    p.opt_int(v.2.map(|x| x as i64));
                    p.opt_int(v.3.map(|x| x as i64));
                }
            }
        }
    }
    let digest = Sha1::digest(&p.0);
    digest
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>()[..16]
        .to_string()
}

fn vectors_dir() -> Option<PathBuf> {
    std::env::var_os("MSSB_VECTORS").map(PathBuf::from)
}

fn reference() -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/reference/GYQE01.json");
    serde_json::from_str(&fs::read_to_string(path).expect("reference file"))
        .expect("reference JSON")
}

#[test]
fn geopalette_models_match_the_reference_hashes() {
    let Some(dir) = vectors_dir() else {
        eprintln!("MSSB_VECTORS is not set; skipping the c3 model hashes");
        return;
    };
    let refs = reference();
    let entries = &refs["entries"];
    let mut files: Vec<PathBuf> = fs::read_dir(dir.join("geo"))
        .expect("geo folder")
        .map(|e| e.expect("entry").path())
        .collect();
    files.sort();
    let (mut matched, mut absent, mut bad) = (0usize, 0usize, Vec::new());
    for path in &files {
        let id = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        let data = fs::read(path).expect("entry bytes");
        let rec = &entries[&id];
        let Some(sections) = rec["sections"].as_array() else {
            continue;
        };
        for s in sections {
            if s[1].as_str() != Some("geopalette") {
                continue;
            }
            let idx = s[0].as_u64().expect("index").to_string();
            let offset = s[2].as_u64().expect("offset") as usize;
            let got = match c3::parse_geopalette(&data, offset).expect("parse") {
                Some(m) if m.triangle_count() > 0 => Some(model_hash(&m)),
                _ => None,
            };
            match (got, rec["models"][&idx].as_str()) {
                (Some(g), Some(want)) if g == want => matched += 1,
                (None, None) => absent += 1,
                (g, want) => bad.push(format!(
                    "entry {id} section {idx}: rust {g:?} python {want:?}"
                )),
            }
        }
    }
    eprintln!(
        "model hashes: {matched} match, {absent} with no triangles, {} differ",
        bad.len()
    );
    assert!(
        bad.is_empty(),
        "{} models differ:\n{}",
        bad.len(),
        bad.iter().take(20).cloned().collect::<Vec<_>>().join("\n")
    );
    assert_eq!(matched, 1423, "the reference holds 1,423 model hashes");
}

// ------------------------------------------------------------- glTF --

fn load_case(dir: &Path) -> Value {
    let read =
        |name: &str| fs::read_to_string(dir.join(name)).unwrap_or_else(|e| panic!("{name}: {e}"));
    serde_json::from_str(&read("meta.json")).expect("meta")
}

#[test]
fn glb_and_obj_match_python() {
    let Some(dir) = vectors_dir() else {
        eprintln!("MSSB_VECTORS is not set; skipping the c3 glTF vectors");
        return;
    };
    let cases: Vec<Value> =
        serde_json::from_str(&fs::read_to_string(dir.join("cases.json")).expect("cases.json"))
            .expect("cases JSON");
    let (mut glb_n, mut obj_n) = (0usize, 0usize);
    let mut per_kind: HashMap<String, usize> = HashMap::new();
    let mut failures = Vec::new();
    for case in &cases {
        let name = case["dir"].as_str().expect("dir");
        let cdir = dir.join("glb").join(name);
        let _meta = load_case(&cdir);
        let model = model_of(
            &serde_json::from_str(&fs::read_to_string(cdir.join("model.json")).expect("model"))
                .expect("model JSON"),
        );
        let order: Vec<usize> = serde_json::from_str::<Vec<usize>>(
            &fs::read_to_string(cdir.join("textures.json")).expect("textures.json"),
        )
        .expect("texture list");
        let textures: HashMap<usize, Vec<u8>> = order
            .iter()
            .map(|&i| {
                (
                    i,
                    fs::read(cdir.join("textures").join(format!("{i}.png"))).expect("png"),
                )
            })
            .collect();
        let modes: HashMap<usize, String> = serde_json::from_str::<HashMap<String, String>>(
            &fs::read_to_string(cdir.join("tex_modes.json")).expect("tex_modes"),
        )
        .expect("modes")
        .into_iter()
        .map(|(k, v)| (k.parse().expect("texture index"), v))
        .collect();
        let bones_v: Value =
            serde_json::from_str(&fs::read_to_string(cdir.join("bones.json")).expect("bones"))
                .expect("bones JSON");
        let bones = bones_of(&bones_v).unwrap_or_default();
        let sw_v: Value = serde_json::from_str(
            &fs::read_to_string(cdir.join("skin_weights.json")).expect("skin"),
        )
        .expect("skin JSON");
        let skin = skin_of(&sw_v);
        let banks_v: Value =
            serde_json::from_str(&fs::read_to_string(cdir.join("banks.json")).expect("banks"))
                .expect("banks JSON");
        let banks_owned: Vec<(String, Bank, Option<Value>)> = banks_v
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|b| {
                        (
                            b["label"].as_str().unwrap_or("").to_string(),
                            bank_of(&b["bank"]),
                            Some(b["key"].clone()),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        let rig_banks: Vec<RigBank> = banks_owned
            .iter()
            .map(|(label, bank, key)| RigBank {
                label: label.clone(),
                bank,
                key: key.clone(),
            })
            .collect();

        let got = gltf::to_glb(&model, &textures, &bones, skin.as_ref(), &rig_banks, &modes);
        let want = fs::read(cdir.join("expected.glb")).expect("expected.glb");
        let (gj, gb) = split_glb(&got);
        let (wj, wb) = split_glb(&want);
        let kind = case["kind"].as_str().unwrap_or("").to_string();
        if !same_json(&gj, &wj) {
            failures.push(format!("{name} ({kind}): JSON chunk differs"));
        } else if gb != wb {
            let first = gb
                .iter()
                .zip(&wb)
                .position(|(a, b)| a != b)
                .unwrap_or(gb.len().min(wb.len()));
            failures.push(format!(
                "{name} ({kind}): BIN differs at byte {first} (lengths {} and {})",
                gb.len(),
                wb.len()
            ));
        } else {
            glb_n += 1;
            *per_kind.entry(kind).or_default() += 1;
        }
        if let Ok(obj) = fs::read_to_string(cdir.join("expected.obj")) {
            obj_n += 1;
            if gltf::to_obj(&model, None) != obj {
                failures.push(format!("{name}: OBJ text differs"));
            }
        }
    }
    eprintln!(
        "glTF: {glb_n} of {} match ({per_kind:?}); OBJ: {obj_n} checked",
        cases.len()
    );
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert!(!cases.is_empty(), "no glTF cases in cases.json");
}

// ------------------------------------------------------------ cp932 --

#[test]
fn cstr_decodes_like_python_cp932() {
    let Some(dir) = vectors_dir() else {
        eprintln!("MSSB_VECTORS is not set; skipping the cp932 vectors");
        return;
    };
    let text = fs::read_to_string(dir.join("cp932.jsonl")).expect("cp932.jsonl");
    let (mut n, mut bad) = (0usize, Vec::new());
    for line in text.lines() {
        let v: Value = serde_json::from_str(line).expect("line");
        let raw = hex_bytes(v[0].as_str().expect("hex"));
        let want = v[1].as_str().expect("text");
        let mut data = raw.clone();
        data.push(0);
        let got = c3::cstr(&data, 0);
        n += 1;
        if got != want {
            bad.push(format!("{:02x?}: rust {got:?} python {want:?}", raw));
        }
    }
    eprintln!("cp932: {n} strings, {} differ", bad.len());
    assert!(
        bad.is_empty(),
        "{} strings differ:\n{}",
        bad.len(),
        bad.iter().take(20).cloned().collect::<Vec<_>>().join("\n")
    );
}

fn hex_bytes(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("hex byte"))
        .collect()
}
