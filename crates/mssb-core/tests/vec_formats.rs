//! Checks formats.rs, dolphin.rs and the gx decode they use against vectors
//! saved from the Python backend (see crates/PORTING.md). Set `MSSB_VECTORS`
//! to the folder holding `entries/`; without it the test does nothing.
//!
//! The folder has, per entry id N, `N.bin` (the decompressed bytes) and
//! `N.json` (Python's `formats.identify`, `store.info` and dolphin names).
//! The reference file `tests/reference/GYQE01.json` gives the sections and the
//! RGBA hashes of every texture, which are checked too.

use std::path::{Path, PathBuf};

use mssb_core::dolphin;
use mssb_core::formats::{self, FileInfo};
use serde_json::{json, Value};
use sha1::{Digest, Sha1};

fn hex(b: &[u8]) -> String {
    Sha1::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}

/// The first 16 hex digits of a SHA-1, as the reference file writes them.
fn h16(b: &[u8]) -> String {
    hex(b)[..16].to_string()
}

/// Numbers as f64, so 1 and 1.0 compare equal (Python writes `0` where Rust has `0.0`).
fn norm(v: &Value) -> Value {
    match v {
        Value::Number(n) => match n.as_f64() {
            Some(f) => json!(f),
            None => v.clone(),
        },
        Value::Array(a) => Value::Array(a.iter().map(norm).collect()),
        Value::Object(o) => Value::Object(o.iter().map(|(k, v)| (k.clone(), norm(v))).collect()),
        _ => v.clone(),
    }
}

/// The FileInfo as Python's dump writes it.
fn fi_json(fi: &FileInfo) -> Result<Value, String> {
    let mut v = serde_json::to_value(fi).map_err(|e| e.to_string())?;
    let obj = v.as_object_mut().ok_or("FileInfo is not an object")?;
    obj.insert("label".into(), json!(fi.label()));
    obj.insert(
        "musyx".into(),
        match &fi.musyx {
            Some(g) => json!({"id": g.id, "type": g.typ, "samples": g.samples.len()}),
            None => Value::Null,
        },
    );
    Ok(v)
}

/// The path of the first difference between two JSON values, for the report.
fn first_diff(a: &Value, b: &Value, path: &str) -> Option<String> {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            let mut keys: Vec<&String> = x.keys().chain(y.keys()).collect();
            keys.sort();
            keys.dedup();
            for k in keys {
                let p = format!("{path}.{k}");
                match (x.get(k), y.get(k)) {
                    (Some(p1), Some(p2)) => {
                        if let Some(d) = first_diff(p1, p2, &p) {
                            return Some(d);
                        }
                    }
                    _ => return Some(format!("{p} missing on one side")),
                }
            }
            None
        }
        (Value::Array(x), Value::Array(y)) => {
            if x.len() != y.len() {
                return Some(format!("{path} length {} vs {}", x.len(), y.len()));
            }
            x.iter()
                .zip(y)
                .enumerate()
                .find_map(|(i, (p1, p2))| first_diff(p1, p2, &format!("{path}[{i}]")))
        }
        _ if a == b => None,
        _ => Some(format!("{path}: {a} vs {b}")),
    }
}

/// Compare one Rust result with Python's. Returns the Rust info when it is Ok.
fn compare(
    label: &str,
    py: &Value,
    got: anyhow::Result<FileInfo>,
    bad: &mut Vec<String>,
) -> Option<FileInfo> {
    if let Some(err) = py.get("error") {
        if got.is_ok() {
            bad.push(format!("{label}: Python raised {err}, Rust returned Ok"));
        }
        return None;
    }
    match got {
        Err(e) => {
            bad.push(format!("{label}: Rust error: {e}"));
            None
        }
        Ok(fi) => {
            match fi_json(&fi) {
                Ok(rs) => {
                    if let Some(d) = first_diff(&norm(&rs), &norm(py), label) {
                        bad.push(format!("json differs at {d}"));
                    }
                }
                Err(e) => bad.push(format!("{label}: dump failed: {e}")),
            }
            Some(fi)
        }
    }
}

fn load_reference() -> Option<Value> {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/reference/GYQE01.json");
    let text = std::fs::read_to_string(p).ok()?;
    serde_json::from_str(&text).ok()
}

/// Checks one entry. Returns the list of mismatches (empty when it matches).
fn check_entry(dir: &Path, id: u64, reference: Option<&Value>) -> Vec<String> {
    let mut bad = Vec::new();
    let py: Value = match std::fs::read(dir.join(format!("{id}.json")))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
    {
        Some(v) => v,
        None => return vec!["json unreadable".into()],
    };
    if py.get("data_error").is_some() {
        return bad;
    }
    let data = match std::fs::read(dir.join(format!("{id}.bin"))) {
        Ok(d) => d,
        Err(e) => return vec![format!("bin unreadable: {e}")],
    };
    let dtk = py["dtk"].as_bool().unwrap_or(false);

    // formats::identify, for every entry
    let ident = compare(
        "identify",
        &py["identify"],
        formats::identify(&data),
        &mut bad,
    );

    // store.info: dtk_info for disc entries, identify otherwise
    let info_got = if dtk {
        Ok(formats::dtk_info(data.len()))
    } else {
        formats::identify(&data)
    };
    let info = compare("info", &py["info"], info_got, &mut bad);

    // dolphin names of the info's textures
    if let (Some(fi), Some(names)) = (info.as_ref(), py.get("dolphin")) {
        let rs: Vec<String> = fi
            .all_textures()
            .iter()
            .map(|(_, t)| {
                dolphin::texture_name(&data, t, None).unwrap_or_else(|e| format!("error: {e}"))
            })
            .collect();
        if norm(&json!(rs)) != norm(names) {
            bad.push(format!(
                "dolphin names differ: {:?} vs {}",
                rs.first(),
                names
            ));
        }
    }
    let _ = ident;

    // the reference file: file hash, sections and textures
    if let Some(rec) = reference.and_then(|r| r["entries"].get(id.to_string())) {
        if rec.get("error").is_none() {
            if let Some(f) = rec.get("file").and_then(Value::as_str) {
                if h16(&data) != f {
                    bad.push("reference: file hash".into());
                }
            }
            if let Some(fi) = info.as_ref() {
                match rec.get("sections") {
                    Some(secs) => {
                        let rs: Vec<Value> = fi
                            .sections
                            .iter()
                            .map(|s| json!([s.index, s.kind, s.offset, s.size]))
                            .collect();
                        if norm(&json!(rs)) != norm(secs) {
                            bad.push("reference: sections".into());
                        }
                    }
                    None => {
                        if !fi.sections.is_empty() {
                            bad.push("reference: has no sections, Rust has some".into());
                        }
                    }
                }
                match rec.get("textures") {
                    Some(texs) => {
                        let expect = texs.as_array().cloned().unwrap_or_default();
                        let all = fi.all_textures();
                        if all.len() != expect.len() {
                            bad.push(format!(
                                "reference: {} textures vs {}",
                                all.len(),
                                expect.len()
                            ));
                        }
                        for (i, ((_, t), want)) in all.iter().zip(&expect).enumerate() {
                            let got = match t.decode_rgba(&data) {
                                Ok(px) => json!([t.fmt, t.width, t.height, h16(&px)]),
                                Err(_) => json!([t.fmt, t.width, t.height, "error"]),
                            };
                            let want_err = want
                                .get(3)
                                .and_then(Value::as_str)
                                .is_some_and(|s| s.starts_with("error"));
                            let ok = if want_err {
                                got.get(3) == Some(&json!("error"))
                            } else {
                                &got == want
                            };
                            if !ok {
                                bad.push(format!("reference: texture {i}: {got} vs {want}"));
                                break;
                            }
                        }
                    }
                    None => {
                        if !fi.all_textures().is_empty() {
                            bad.push("reference: has no textures, Rust has some".into());
                        }
                    }
                }
            }
        }
    }
    bad
}

#[test]
fn entries_match_python() {
    let Some(root) = std::env::var_os("MSSB_VECTORS") else {
        return;
    };
    let dir = PathBuf::from(root).join("entries");
    let reference = load_reference();
    let mut ids: Vec<u64> = std::fs::read_dir(&dir)
        .expect("entries folder")
        .filter_map(|e| {
            let p = e.ok()?.path();
            (p.extension()? == "json").then(|| p.file_stem()?.to_str()?.parse().ok())?
        })
        .collect();
    ids.sort_unstable();

    let mut full = 0usize;
    let mut failures: Vec<String> = Vec::new();
    for &id in &ids {
        let bad = check_entry(&dir, id, reference.as_ref());
        if bad.is_empty() {
            full += 1;
        } else {
            failures.push(format!("entry {id}: {}", bad.join("; ")));
        }
    }
    eprintln!(
        "formats vectors: {full} of {} entries match fully",
        ids.len()
    );
    for f in failures.iter().take(20) {
        eprintln!("  {f}");
    }
    assert!(failures.is_empty(), "{} entries differ", failures.len());
}
