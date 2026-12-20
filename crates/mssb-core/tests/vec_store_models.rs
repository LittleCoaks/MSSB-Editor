//! Checks the Store's model methods (models, banks, variants, parts, glTF, COLLADA,
//! scenes, collision meshes, stadium detail) against the Python backend.
//!
//! The reference is written by `make_store_models_vectors.py` (kept outside the
//! repo). Set `MSSB_VECTORS` to its `out/` folder and `MSSB_GAME` to the same
//! disc, and point `MSSB_EDITOR_HOME` at the same scratch folder the Python run
//! used. Without `MSSB_VECTORS` the test returns early, so CI skips it.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Result;
use mssb_core::disc::sha1_hex;
use mssb_core::game::Game;
use mssb_core::stadiums;
use mssb_core::store::models::ModelOpts;
use mssb_core::store::Store;
use serde::Serialize;
use serde_json::Value;

fn vectors() -> Option<PathBuf> {
    std::env::var_os("MSSB_VECTORS")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn load(dir: &Path, name: &str) -> Value {
    let text = fs::read_to_string(dir.join(name))
        .unwrap_or_else(|e| panic!("reading {name} from MSSB_VECTORS: {e}"));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("parsing {name}: {e}"))
}

/// Records a mismatch unless the Rust result equals the Python result (or both fail).
fn check<T: Serialize>(bad: &mut Vec<String>, label: &str, want: &Value, got: Result<T>) {
    if let Some(err) = want.get("error") {
        if got.is_ok() {
            bad.push(format!("{label}: python raised {err}, rust returned Ok"));
        }
        return;
    }
    match got {
        Err(e) => bad.push(format!(
            "{label}: rust error {e:#}, python returned a value"
        )),
        Ok(v) => {
            let got = serde_json::to_value(v).expect("to_value");
            if got != want["ok"] {
                bad.push(format!("{label}: JSON differs"));
            }
        }
    }
}

/// Splits a binary glTF into its JSON document and BIN chunk.
fn split_glb(b: &[u8]) -> (Value, Vec<u8>) {
    let u32_at = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap()) as usize;
    assert_eq!(&b[0..4], b"glTF", "glb magic");
    let n0 = u32_at(12);
    assert_eq!(&b[16..20], b"JSON", "first chunk");
    let doc: Value = serde_json::from_slice(&b[20..20 + n0]).expect("glb JSON");
    let off = 20 + n0;
    let n1 = u32_at(off);
    assert_eq!(&b[off + 4..off + 8], b"BIN\0", "second chunk");
    (doc, b[off + 8..off + 8 + n1].to_vec())
}

/// The (index, sha1) pairs of a Python `pngs` dict, and of a Rust PNG set.
fn png_hashes_want(v: &Value) -> Vec<(usize, String)> {
    let mut out: Vec<(usize, String)> = v
        .as_object()
        .map(|m| {
            m.iter()
                .map(|(k, s)| {
                    (
                        k.parse().expect("png index"),
                        s.as_str().unwrap().to_string(),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    out.sort();
    out
}

fn opts_of(item: &Value) -> ModelOpts {
    ModelOpts {
        rig: item["rig"].as_bool().unwrap_or(false),
        bank_keys: item["bank_keys"]
            .as_array()
            .map(|a| a.iter().map(|k| k.as_str().unwrap().to_string()).collect())
            .unwrap_or_default(),
        parts: item["parts"].as_str().unwrap_or("").to_string(),
        variant: item["variant"].as_u64().map(|v| v as usize),
        pose: item["pose"].as_u64().map(|v| v as usize),
    }
}

#[test]
fn store_models_match_python() {
    let Some(dir) = vectors() else {
        return;
    };
    let game_path = std::env::var_os("MSSB_GAME")
        .map(PathBuf::from)
        .expect("MSSB_GAME must name the same disc the vectors were recorded from");
    let manifest = load(&dir, "manifest.json");
    let game = Game::detect(Some(game_path.as_path()), None);
    let st = Store::open(None, None, Some(game)).expect("store");
    let mut bad: Vec<String> = Vec::new();
    let mut counts: Vec<(&str, usize)> = Vec::new();

    // ---- the entries with models or an actor: the same set, and the same results
    let want_ids: Vec<u64> = manifest["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_u64().unwrap())
        .collect();
    let mut got_ids: Vec<u64> = Vec::new();
    for e in &st.entries {
        let models = st.models(e);
        let actor = st.actor(e);
        let has_models = models.as_ref().is_ok_and(|m| !m.is_empty());
        let has_actor = actor.as_ref().is_ok_and(|a| a.is_some());
        if has_models || has_actor {
            got_ids.push(e.id);
        }
    }
    if got_ids != want_ids {
        bad.push(format!(
            "entries with models or an actor: rust {} python {}",
            got_ids.len(),
            want_ids.len()
        ));
    }
    let mut n_entries = 0;
    for rec in manifest["models"].as_array().unwrap() {
        let id = rec["id"].as_u64().unwrap();
        let Some(e) = st.by_id(id) else {
            bad.push(format!("entry {id} is not in the Rust index"));
            continue;
        };
        n_entries += 1;
        check(
            &mut bad,
            &format!("models {id}"),
            &rec["models"],
            st.models(e),
        );
        check(&mut bad, &format!("banks {id}"), &rec["banks"], st.banks(e));
        check(
            &mut bad,
            &format!("variants {id}"),
            &rec["variants"],
            st.variants(e),
        );
        check(&mut bad, &format!("parts {id}"), &rec["parts"], st.parts(e));
    }
    counts.push(("entries (models/banks/variants/parts)", n_entries));

    // ---- glTF
    let mut n_glb = 0;
    for item in manifest["glb"].as_array().unwrap() {
        let id = item["id"].as_u64().unwrap();
        let sec = item["section"].as_u64().unwrap() as usize;
        let e = st.by_id(id).expect("entry");
        let label = format!("glb {id} section {sec} {}", item["parts"]);
        let got = st.glb(e, sec, &opts_of(item));
        n_glb += 1;
        if item.get("error").is_some() {
            if got.is_ok() {
                bad.push(format!("{label}: python raised, rust returned Ok"));
            }
            continue;
        }
        match got {
            Err(err) => bad.push(format!("{label}: rust error {err:#}")),
            Ok(g) => compare_glb(&mut bad, &label, &dir, item, &g),
        }
    }
    for item in manifest["scene_glb"].as_array().unwrap() {
        let id = item["id"].as_u64().unwrap();
        let e = st.by_id(id).expect("entry");
        let got = st.scene_glb(e);
        n_glb += 1;
        if item.get("error").is_some() {
            if got.is_ok() {
                bad.push(format!("scene_glb {id}: python raised, rust returned Ok"));
            }
            continue;
        }
        match got {
            Err(err) => bad.push(format!("scene_glb {id}: rust error {err:#}")),
            Ok(g) => compare_glb(&mut bad, &format!("scene_glb {id}"), &dir, item, &g),
        }
    }
    counts.push(("glb calls", n_glb));

    // ---- COLLADA: the XML byte for byte, and the PNG hashes
    let mut n_dae = 0;
    for item in manifest["collada"].as_array().unwrap() {
        let id = item["id"].as_u64().unwrap();
        let sec = item["section"].as_u64().unwrap() as usize;
        let stem = item["stem"].as_str().unwrap();
        let e = st.by_id(id).expect("entry");
        let label = format!("collada {id} section {sec}");
        n_dae += 1;
        let got = st.collada(e, sec, stem, &opts_of(item));
        compare_dae(&mut bad, &label, &dir, item, got);
    }
    for item in manifest["scene_collada"].as_array().unwrap() {
        let id = item["id"].as_u64().unwrap();
        let e = st.by_id(id).expect("entry");
        let stem = item["stem"].as_str().unwrap();
        n_dae += 1;
        let got = st.scene_collada(e, stem);
        compare_dae(&mut bad, &format!("scene_collada {id}"), &dir, item, got);
    }
    counts.push(("collada documents", n_dae));

    // ---- COLLADA zips: the member names in order, and each member's hash
    let mut n_zip = 0;
    for (kind, list) in [
        ("collada_zip", manifest["collada_zip"].as_array().unwrap()),
        (
            "scene_collada_zip",
            manifest["scene_collada_zip"].as_array().unwrap(),
        ),
    ] {
        for item in list {
            let id = item["id"].as_u64().unwrap();
            let e = st.by_id(id).expect("entry");
            let got = if kind == "collada_zip" {
                let sec = item["section"].as_u64().unwrap() as usize;
                st.collada_zip(e, sec, "model", &opts_of(item))
            } else {
                st.scene_collada_zip(e, "scene")
            };
            n_zip += 1;
            if item.get("error").is_some() {
                if got.is_ok() {
                    bad.push(format!("{kind} {id}: python raised, rust returned Ok"));
                }
                continue;
            }
            match got {
                Err(err) => bad.push(format!("{kind} {id}: rust error {err:#}")),
                Ok(z) => {
                    let want: Vec<(String, String)> = item["files"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|f| {
                            (
                                f[0].as_str().unwrap().to_string(),
                                f[1].as_str().unwrap().to_string(),
                            )
                        })
                        .collect();
                    let mut ar = zip::ZipArchive::new(std::io::Cursor::new(z)).expect("zip");
                    let mut got_files = Vec::new();
                    for i in 0..ar.len() {
                        let mut f = ar.by_index(i).unwrap();
                        let name = f.name().to_string();
                        let mut buf = Vec::new();
                        std::io::Read::read_to_end(&mut f, &mut buf).unwrap();
                        got_files.push((name, sha1_hex(&buf)));
                    }
                    if got_files != want {
                        bad.push(format!(
                            "{kind} {id}: members differ: rust {got_files:?} python {want:?}"
                        ));
                    }
                }
            }
        }
    }
    counts.push(("collada zips", n_zip));

    // ---- collision meshes of every stadium file, and every park's detail
    let mut n_col = 0;
    for item in manifest["collision"].as_array().unwrap() {
        let id = item["id"].as_u64().unwrap();
        let e = st.by_id(id).expect("entry");
        n_col += 1;
        check(
            &mut bad,
            &format!("collision {id}"),
            &item["result"],
            st.collision_mesh(e),
        );
    }
    counts.push(("collision meshes", n_col));
    let mut n_det = 0;
    for item in manifest["detail"].as_array().unwrap() {
        let sid = item["sid"].as_u64().unwrap() as usize;
        n_det += 1;
        let got = stadiums::detail(&st, sid).map(|d| (*d).clone());
        check(&mut bad, &format!("detail {sid}"), &item["result"], got);
    }
    counts.push(("stadium details", n_det));
    let summary_want = &manifest["summary"];
    check(
        &mut bad,
        "stadiums.summary",
        summary_want,
        Ok::<_, anyhow::Error>(stadiums::summary(&st.entries)),
    );

    for (what, n) in &counts {
        eprintln!("{what}: {n} checked");
    }
    assert!(
        bad.is_empty(),
        "{} mismatches:\n{}",
        bad.len(),
        bad.join("\n")
    );
}

fn compare_glb(bad: &mut Vec<String>, label: &str, dir: &Path, item: &Value, got: &[u8]) {
    let want = fs::read(dir.join(item["file"].as_str().unwrap())).expect("glb vector");
    if got.len() != want.len() {
        bad.push(format!(
            "{label}: glb length {} python {}",
            got.len(),
            want.len()
        ));
    }
    let (gdoc, gbin) = split_glb(got);
    let (wdoc, wbin) = split_glb(&want);
    if gdoc != wdoc {
        bad.push(format!("{label}: glTF JSON differs"));
    }
    if gbin != wbin {
        bad.push(format!("{label}: BIN chunk differs"));
    }
}

fn compare_dae(
    bad: &mut Vec<String>,
    label: &str,
    dir: &Path,
    item: &Value,
    got: Result<(String, mssb_core::store::models::Pngs)>,
) {
    if item.get("error").is_some() {
        if got.is_ok() {
            bad.push(format!("{label}: python raised, rust returned Ok"));
        }
        return;
    }
    let (xml, pngs) = match got {
        Ok(v) => v,
        Err(e) => {
            bad.push(format!("{label}: rust error {e:#}"));
            return;
        }
    };
    let want = fs::read_to_string(dir.join(item["xml"].as_str().unwrap())).expect("dae vector");
    if xml != want {
        bad.push(format!("{label}: COLLADA XML differs"));
    }
    let mut have: Vec<(usize, String)> = pngs.iter().map(|(i, p)| (i, sha1_hex(p))).collect();
    have.sort();
    if have != png_hashes_want(&item["pngs"]) {
        bad.push(format!("{label}: PNG set differs"));
    }
}
