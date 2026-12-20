//! Checks the roster module (zzzzdat/roster.py) against the Python backend:
//! the summary, the character list, every character's detail (key order and
//! values), and the files `export` writes for each `what` option.
//!
//! The reference is written by `make_roster_vectors.py` (kept outside the
//! repo). Set `MSSB_VECTORS` to its `out/` folder and `MSSB_GAME` to the same
//! disc. Without `MSSB_VECTORS` the test returns early, so CI skips it.
//!
//! PNG files are compared by their decoded RGBA pixels, everything else
//! byte for byte. JSON is compared value by value, and object keys must come
//! in the same order.

use std::collections::BTreeSet;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};

use anyhow::Result;
use mssb_core::game::Game;
use mssb_core::roster;
use mssb_core::store::Store;
use serde::Serialize;
use serde_json::Value;

fn vectors() -> Option<PathBuf> {
    std::env::var_os("MSSB_VECTORS")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn load(path: &Path) -> Value {
    let text = fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("reading {} from MSSB_VECTORS: {e}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("parsing {}: {e}", path.display()))
}

/// Compares two JSON values. Object keys must match in order; the first
/// differences are recorded in `bad`.
fn same_json(want: &Value, got: &Value, at: &str, bad: &mut Vec<String>) {
    match (want, got) {
        (Value::Object(a), Value::Object(b)) => {
            let ka: Vec<&String> = a.keys().collect();
            let kb: Vec<&String> = b.keys().collect();
            if ka != kb {
                bad.push(format!("{at}: keys {ka:?} vs {kb:?}"));
                return;
            }
            for (k, v) in a {
                match b.get(k) {
                    Some(w) => same_json(v, w, &format!("{at}.{k}"), bad),
                    None => bad.push(format!("{at}.{k}: missing")),
                }
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            if a.len() != b.len() {
                bad.push(format!("{at}: {} items vs {}", a.len(), b.len()));
                return;
            }
            for (i, (x, y)) in a.iter().zip(b).enumerate() {
                same_json(x, y, &format!("{at}[{i}]"), bad);
            }
        }
        _ => {
            if want != got {
                bad.push(format!("{at}: {want} vs {got}"));
            }
        }
    }
}

/// Records a mismatch unless the Rust result equals the Python result (or both fail).
fn check<T: Serialize>(bad: &mut Vec<String>, label: &str, want: &Value, got: Result<T>) {
    let got = got.and_then(|v| Ok(serde_json::to_value(v)?));
    check_value(bad, label, want, got);
}

fn check_value(bad: &mut Vec<String>, label: &str, want: &Value, got: Result<Value>) {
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
        Ok(v) => same_json(&want["ok"], &v, label, bad),
    }
}

/// Relative file paths under `root`, with `/` between parts.
fn tree(root: &Path) -> BTreeSet<String> {
    fn walk(dir: &Path, root: &Path, out: &mut BTreeSet<String>) {
        let Ok(rd) = fs::read_dir(dir) else {
            return;
        };
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_dir() {
                walk(&p, root, out);
            } else if let Ok(rel) = p.strip_prefix(root) {
                out.insert(posix(rel));
            }
        }
    }
    let mut out = BTreeSet::new();
    walk(root, root, &mut out);
    out
}

fn posix(rel: &Path) -> String {
    rel.components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

/// Decodes a PNG to 8-bit RGBA. Returns (width, height, pixels).
fn decode_rgba(png_bytes: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    let mut dec = png::Decoder::new(Cursor::new(png_bytes));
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

/// Splits a binary glTF into its JSON document and BIN chunk.
fn split_glb(b: &[u8]) -> Option<(Value, Vec<u8>)> {
    let u32_at = |o: usize| Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?) as usize);
    if b.get(0..4)? != b"glTF" || b.get(16..20)? != b"JSON" {
        return None;
    }
    let n0 = u32_at(12)?;
    let doc: Value = serde_json::from_slice(b.get(20..20 + n0)?).ok()?;
    let off = 20 + n0;
    if b.get(off + 4..off + 8)? != b"BIN\0" {
        return None;
    }
    let n1 = u32_at(off)?;
    Some((doc, b.get(off + 8..off + 8 + n1)?.to_vec()))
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

/// The glTF JSON without the parts that depend on PNG byte size: each buffer
/// view's byteOffset, the byteLength of the image views, and the buffer's byteLength.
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

/// A GLB file: the glTF JSON and the non-image bytes must match, and each
/// embedded image must have the same pixels (PNG byte streams depend on the encoder).
fn same_glb(py: &[u8], rs: &[u8]) -> Result<(), String> {
    let (Some((wdoc, wbin)), Some((gdoc, gbin))) = (split_glb(py), split_glb(rs)) else {
        return Err("not a glb".into());
    };
    let (wimg, gimg) = (image_views(&wdoc), image_views(&gdoc));
    if wimg.len() != gimg.len() {
        return Err(format!("image count {} vs {}", gimg.len(), wimg.len()));
    }
    if normalise(&wdoc, &wimg) != normalise(&gdoc, &gimg) {
        return Err("glTF JSON differs outside the image bytes".into());
    }
    let n_views = wdoc["bufferViews"].as_array().map_or(0, Vec::len);
    for i in (0..n_views).filter(|i| !wimg.contains(i)) {
        if view_bytes(&wdoc, &wbin, i) != view_bytes(&gdoc, &gbin, i) {
            return Err(format!("non-image bufferView {i} differs"));
        }
    }
    for (k, (w, g)) in wimg.iter().zip(&gimg).enumerate() {
        let px = |doc: &Value, bin: &[u8], v: usize| {
            view_bytes(doc, bin, v).and_then(|b| decode_rgba(b).ok())
        };
        if px(&wdoc, &wbin, *w) != px(&gdoc, &gbin, *g) {
            return Err(format!("image {k} pixels differ"));
        }
    }
    Ok(())
}

/// Text files Python writes with `write_text`: on Windows that writes CRLF
/// line ends, where this port writes LF. The two match once the CRs are removed.
fn is_text_export(rel: &str) -> bool {
    [".obj", ".mtl", ".dae"].iter().any(|e| rel.ends_with(e))
}

/// Compares one exported file: GLB and PNG by their pixels, text files with
/// CRLF line ends allowed on the Python side, anything else byte for byte.
/// Returns false and records the difference when they differ.
fn same_file(bad: &mut Vec<String>, rel: &str, py: &Path, rs: &Path, crlf: &mut usize) -> bool {
    let (a, b) = match (fs::read(py), fs::read(rs)) {
        (Ok(a), Ok(b)) => (a, b),
        _ => {
            bad.push(format!("{rel}: unreadable"));
            return false;
        }
    };
    if rel.ends_with(".glb") {
        return match same_glb(&a, &b) {
            Ok(()) => true,
            Err(why) => {
                bad.push(format!("{rel}: {why}"));
                false
            }
        };
    }
    if rel.ends_with(".png") {
        return match (decode_rgba(&a), decode_rgba(&b)) {
            (Ok(x), Ok(y)) if x == y => true,
            (Ok(x), Ok(y)) => {
                bad.push(format!(
                    "{rel}: pixels differ ({}x{} vs {}x{})",
                    x.0, x.1, y.0, y.1
                ));
                false
            }
            _ => {
                bad.push(format!("{rel}: undecodable png"));
                false
            }
        };
    }
    if a == b {
        return true;
    }
    if is_text_export(rel)
        && a.iter()
            .filter(|&&c| c != b'\r')
            .copied()
            .collect::<Vec<u8>>()
            == b
    {
        *crlf += 1;
        return true;
    }
    bad.push(format!("{rel}: bytes differ ({} vs {})", a.len(), b.len()));
    false
}

#[derive(Default)]
struct Counts {
    details: usize,
    exports: usize,
    files: usize,
    pngs: usize,
    crlf: usize,
}

fn check_export(
    bad: &mut Vec<String>,
    st: &Store,
    rec: &Value,
    out_root: &Path,
    scratch: &Path,
    counts: &mut Counts,
) {
    let cid = rec["cid"].as_u64().unwrap_or(u64::MAX) as usize;
    let what: Vec<&str> = rec["what"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let name = rec["dest"].as_str().unwrap_or("");
    let label = format!("export {cid} {what:?} ({name})");
    let py_dest = out_root.join("export").join(name);
    let rs_dest = scratch.join(name);
    let _ = fs::remove_dir_all(&rs_dest);
    fs::create_dir_all(&rs_dest).expect("scratch folder");
    counts.exports += 1;

    let got = roster::export(st, cid, &rs_dest, &what);
    if let Some(err) = rec.get("error") {
        if got.is_ok() {
            bad.push(format!("{label}: python raised {err}, rust returned Ok"));
        }
        return;
    }
    let want_paths: Vec<String> = rec["ok"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    match got {
        Err(e) => {
            bad.push(format!("{label}: rust error {e:#}, python wrote files"));
            return;
        }
        Ok(paths) => {
            let rel: Vec<String> = paths
                .iter()
                .map(|p| {
                    p.strip_prefix(&rs_dest)
                        .map(posix)
                        .unwrap_or_else(|_| p.display().to_string())
                })
                .collect();
            if rel != want_paths {
                bad.push(format!(
                    "{label}: returned paths differ ({} vs {})",
                    rel.len(),
                    want_paths.len()
                ));
            }
        }
    }

    let py_files = tree(&py_dest);
    let rs_files = tree(&rs_dest);
    if py_files != rs_files {
        let only_py: Vec<&String> = py_files.difference(&rs_files).take(5).collect();
        let only_rs: Vec<&String> = rs_files.difference(&py_files).take(5).collect();
        bad.push(format!(
            "{label}: file lists differ: only python {only_py:?}, only rust {only_rs:?}"
        ));
    }
    for rel in py_files.intersection(&rs_files) {
        counts.files += 1;
        if rel.ends_with(".png") {
            counts.pngs += 1;
        }
        same_file(
            bad,
            &format!("{label}: {rel}"),
            &py_dest.join(rel),
            &rs_dest.join(rel),
            &mut counts.crlf,
        );
    }
    let _ = fs::remove_dir_all(&rs_dest);
}

#[test]
fn roster_matches_python() {
    let Some(dir) = vectors() else {
        return;
    };
    let game_path = std::env::var_os("MSSB_GAME")
        .map(PathBuf::from)
        .expect("MSSB_GAME must name the same disc the vectors were recorded from");
    let game = Game::detect(Some(game_path.as_path()), None);
    let st = Store::open(None, None, Some(game)).expect("store");
    let scratch = std::env::temp_dir().join("mssb-vec-roster");
    fs::create_dir_all(&scratch).expect("scratch folder");

    let mut bad: Vec<String> = Vec::new();
    let mut counts = Counts::default();

    check(
        &mut bad,
        "character_ids",
        &load(&dir.join("character_ids.json")),
        Ok(roster::character_ids()),
    );
    check(
        &mut bad,
        "summary",
        &load(&dir.join("summary.json")),
        roster::summary(&st),
    );
    for cid in 0..32 {
        let want = load(&dir.join("detail").join(format!("{cid:02}.json")));
        check(
            &mut bad,
            &format!("detail {cid}"),
            &want,
            roster::detail(&st, cid),
        );
        counts.details += 1;
    }
    let want = load(&dir.join("detail").join("40.json"));
    check(&mut bad, "detail 40", &want, roster::detail(&st, 40));

    let manifest = load(&dir.join("export").join("manifest.json"));
    for rec in manifest.as_array().map(Vec::as_slice).unwrap_or_default() {
        check_export(&mut bad, &st, rec, &dir, &scratch, &mut counts);
    }
    let _ = fs::remove_dir_all(&scratch);

    eprintln!(
        "roster vectors: {} details, {} exports, {} files ({} PNG by pixels), {} text files equal once CRLF is removed, {} differences",
        counts.details,
        counts.exports,
        counts.files,
        counts.pngs,
        counts.crlf,
        bad.len()
    );
    assert!(
        bad.is_empty(),
        "{} roster differences from Python:\n{}",
        bad.len(),
        bad.join("\n")
    );
}
