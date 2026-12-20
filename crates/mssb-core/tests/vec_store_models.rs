//! Checks the Store's model methods (models, banks, variants, parts, glTF, COLLADA,
//! scenes, collision meshes, stadium detail) against the Python backend.
//!
//! The reference is written by `make_store_models_vectors.py` (kept outside the
//! repo). Set `MSSB_VECTORS` to its `out/` folder and `MSSB_GAME` to the same
//! disc, and point `MSSB_EDITOR_HOME` at the same scratch folder the Python run
//! used. Without `MSSB_VECTORS` the test returns early, so CI skips it.
//!
//! PNG byte streams depend on the zlib settings of the encoder, so embedded PNGs
//! are compared by their decoded RGBA pixels and size, not by their bytes.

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

/// The (index, key) pairs of a Python `pngs` dict, sorted by index.
fn png_keys_want(v: &Value) -> Vec<(usize, String)> {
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

/// Decodes a PNG to 8-bit RGBA. Returns (width, height, pixels).
fn decode_rgba(png_bytes: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    let mut dec = png::Decoder::new(std::io::Cursor::new(png_bytes));
    dec.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = dec.read_info()?;
    let size = reader
        .output_buffer_size()
        .ok_or_else(|| anyhow::anyhow!("png image too large"))?;
    let mut buf = vec![0; size];
    let info = reader.next_frame(&mut buf)?;
    buf.truncate(info.buffer_size());
    let rgba = match info.color_type {
        png::ColorType::Rgba => buf,
        png::ColorType::Rgb => buf
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        png::ColorType::Grayscale => buf.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        png::ColorType::GrayscaleAlpha => buf
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect(),
        other => anyhow::bail!("unexpected colour type {other:?} after normalising"),
    };
    Ok((info.width, info.height, rgba))
}

/// Size and a hash of the decoded RGBA pixels. The same key means the same picture.
/// The recorder writes the same key, computed with Pillow.
fn px_key(png_bytes: &[u8]) -> String {
    match decode_rgba(png_bytes) {
        Ok((w, h, px)) => format!("px:{w}x{h}:{}", sha1_hex(&px)),
        Err(e) => format!("undecodable png: {e:#}"),
    }
}

/// The key of a COLLADA zip member: pixels for PNG members, bytes for everything else.
fn member_key(name: &str, data: &[u8]) -> String {
    if name.ends_with(".png") {
        px_key(data)
    } else {
        sha1_hex(data)
    }
}

/// The buffer view indices that the glTF uses for images, in `images` order.
fn image_views(doc: &Value) -> Vec<usize> {
    doc["images"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|i| i["bufferView"].as_u64().map(|v| v as usize))
                .collect()
        })
        .unwrap_or_default()
}

/// The bytes of one buffer view, or None when the view is out of range.
fn view_bytes<'a>(doc: &Value, bin: &'a [u8], i: usize) -> Option<&'a [u8]> {
    let v = &doc["bufferViews"][i];
    let off = v["byteOffset"].as_u64().unwrap_or(0) as usize;
    let len = v["byteLength"].as_u64()? as usize;
    bin.get(off..off.checked_add(len)?)
}

/// The glTF JSON with the parts that depend on PNG byte size removed: every buffer
/// view's byteOffset (the image bytes shift the views after them), the byteLength of
/// the image views, and the total byteLength of the buffer.
fn normalise(doc: &Value, images: &[usize]) -> Value {
    let mut d = doc.clone();
    if let Some(views) = d.get_mut("bufferViews").and_then(Value::as_array_mut) {
        for (i, v) in views.iter_mut().enumerate() {
            if let Some(o) = v.as_object_mut() {
                o.remove("byteOffset");
                if images.contains(&i) {
                    o.remove("byteLength");
                }
            }
        }
    }
    if let Some(b) = d
        .get_mut("buffers")
        .and_then(Value::as_array_mut)
        .and_then(|a| a.get_mut(0))
        .and_then(Value::as_object_mut)
    {
        b.remove("byteLength");
    }
    d
}

/// Compares one GLB with the Python file. Returns the number of embedded images compared.
fn compare_glb(bad: &mut Vec<String>, label: &str, dir: &Path, item: &Value, got: &[u8]) -> usize {
    let want = fs::read(dir.join(item["file"].as_str().unwrap())).expect("glb vector");
    let (gdoc, gbin) = split_glb(got);
    let (wdoc, wbin) = split_glb(&want);
    let gimg = image_views(&gdoc);
    let wimg = image_views(&wdoc);
    if gimg.len() != wimg.len() {
        bad.push(format!(
            "{label}: image count rust {} python {}",
            gimg.len(),
            wimg.len()
        ));
        return 0;
    }
    if normalise(&gdoc, &gimg) != normalise(&wdoc, &wimg) {
        bad.push(format!(
            "{label}: glTF JSON differs outside the image bytes"
        ));
    }
    let n_views = gdoc["bufferViews"].as_array().map_or(0, Vec::len);
    let n_views_w = wdoc["bufferViews"].as_array().map_or(0, Vec::len);
    if n_views != n_views_w {
        bad.push(format!(
            "{label}: bufferView count rust {n_views} python {n_views_w}"
        ));
    }
    for i in (0..n_views).filter(|i| !gimg.contains(i)) {
        match (view_bytes(&gdoc, &gbin, i), view_bytes(&wdoc, &wbin, i)) {
            (Some(a), Some(b)) if a == b => {}
            _ => bad.push(format!("{label}: non-image bufferView {i} differs")),
        }
    }
    for (k, (gi, wi)) in gimg.iter().zip(&wimg).enumerate() {
        let name = wdoc["images"][k]["name"].as_str().unwrap_or("");
        let mime = wdoc["images"][k]["mimeType"].as_str().unwrap_or("");
        let key = |doc: &Value, bin: &[u8], v: usize| {
            view_bytes(doc, bin, v).map_or_else(|| "missing bufferView".to_string(), px_key)
        };
        let (kg, kw) = (key(&gdoc, &gbin, *gi), key(&wdoc, &wbin, *wi));
        if kg != kw {
            bad.push(format!(
                "{label}: image {k} ({name}, {mime}) pixels differ: rust {kg} python {kw}"
            ));
        }
    }
    gimg.len()
}

/// Compares a COLLADA document. The XML must be byte-identical. PNGs compare by pixels.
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
    let mut have: Vec<(usize, String)> = pngs.iter().map(|(i, p)| (i, px_key(p))).collect();
    have.sort();
    let want_keys = png_keys_want(&item["pngs"]);
    if have != want_keys {
        bad.push(format!(
            "{label}: PNG pixels differ: rust {have:?} python {want_keys:?}"
        ));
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
    let mut n_imgs = 0;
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
            Ok(g) => n_imgs += compare_glb(&mut bad, &label, &dir, item, &g),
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
            Ok(g) => n_imgs += compare_glb(&mut bad, &format!("scene_glb {id}"), &dir, item, &g),
        }
    }
    counts.push(("glb calls", n_glb));
    counts.push(("glb embedded images (pixels)", n_imgs));

    // ---- COLLADA: the XML byte for byte, and the PNG pixels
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

    // ---- COLLADA zips: the member names in order, and each member's key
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
                        let key = member_key(&name, &buf);
                        got_files.push((name, key));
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
