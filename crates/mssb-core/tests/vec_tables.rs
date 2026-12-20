//! Checks the chars, presets, collision, placement and structview ports against
//! the Python backend's outputs on the retail disc.
//!
//! Reads the folder named by `MSSB_VECTORS` (written by `tables-vectors/gen_vectors.py`
//! outside this repo, because the inputs are game data). Skips when the variable is unset.
//! Numbers are compared bit for bit: integers as integers, floats by their f64 bits
//! (the generator writes each Python float as "f:<hex bits>").

use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::Result;
use mssb_core::{chars, collision, placement, presets, structview};
use serde_json::{json, Value};

fn same(a: &Value, b: &Value) -> bool {
    // a Python float: "f:" and its IEEE bits in hex
    if let Value::String(s) = b {
        if let Some(hex) = s.strip_prefix("f:") {
            return match (u64::from_str_radix(hex, 16), a.as_f64()) {
                (Ok(bits), Some(v)) => v.to_bits() == bits,
                _ => false,
            };
        }
    }
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            if let (Some(p), Some(q)) = (x.as_u64(), y.as_u64()) {
                p == q
            } else if let (Some(p), Some(q)) = (x.as_i64(), y.as_i64()) {
                p == q
            } else {
                match (x.as_f64(), y.as_f64()) {
                    (Some(p), Some(q)) => p.to_bits() == q.to_bits(),
                    _ => false,
                }
            }
        }
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| same(p, q))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| same(v, w)))
        }
        _ => a == b,
    }
}

fn to_value<T: serde::Serialize>(v: T) -> Result<Value> {
    Ok(serde_json::to_value(v)?)
}

fn consts() -> Result<Value> {
    Ok(json!({
        "CHARACTER_ID": to_value(chars::CHARACTER_ID.to_vec())?,
        "VOICE_GROUP": to_value(chars::VOICE_GROUP.to_vec())?,
        "VOICE_SLOTS": to_value(&*chars::VOICE_SLOTS)?,
        "SLOT_MODEL": to_value(chars::SLOT_MODEL.to_vec())?,
        "SLOT_TEXTURE_SET": to_value(chars::SLOT_TEXTURE_SET.to_vec())?,
        "TEXTURE_SET_SLOT": to_value(&*chars::TEXTURE_SET_SLOT)?,
        "MODEL_SLOTS": to_value(&*chars::MODEL_SLOTS)?,
        "SLOT_TABLE": to_value(chars::SLOT_TABLE.to_vec())?,
        "EVENT_SETS": to_value(chars::EVENT_SETS.to_vec())?,
        "SLOT_NAMES": to_value(chars::SLOT_NAMES.to_vec())?,
        "TRACK_FILES": to_value(chars::TRACK_FILES)?,
        "SUB_ITEM_NAMES": to_value(chars::SUB_ITEM_NAMES)?,
        "HAND_TABLE_ROLES": to_value(chars::HAND_TABLE_ROLES)?,
        "ID_BASE_SLOT": to_value(chars::ID_BASE_SLOT)?,
        "ID_VOICE_GROUP": to_value(chars::ID_VOICE_GROUP)?,
    }))
}

/// Runs one case; `dir` holds the bin files named by the case.
fn run(dir: &std::path::Path, case: &Value) -> Result<Value> {
    let bin = |key: &str| -> Result<Vec<u8>> {
        let name = case[key]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("no {key}"))?;
        Ok(std::fs::read(dir.join(name))?)
    };
    let module = case["module"].as_str().unwrap_or("");
    let func = case["fn"].as_str().unwrap_or("");
    match (module, func) {
        ("chars", "classify") => to_value(chars::classify(case["va"].as_u64().unwrap_or(0))),
        ("chars", "classify_entry") => {
            let refs: Vec<String> = case["refs"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            to_value(chars::classify_entry(&refs)?)
        }
        ("chars", "variants_of") => to_value(chars::variants_of(
            case["slot"].as_u64().unwrap_or(0) as usize,
        )),
        ("chars", "track_name") => to_value(chars::track_name(
            case["track"].as_u64().unwrap_or(0) as usize
        )),
        ("chars", "base_name") => to_value(chars::base_name(case["name"].as_str().unwrap_or(""))),
        ("chars", "slot_from_community") => to_value(chars::slot_from_community(
            case["name"].as_str().unwrap_or(""),
        )),
        ("chars", "consts") => consts(),
        ("presets", "is_roster") => to_value(presets::is_roster(&bin("input")?)),
        ("presets", "parse") => to_value(presets::parse(&bin("input")?)?),
        ("presets", "summary") => to_value(presets::summary(&bin("input")?)),
        ("presets", "lineups") => to_value(presets::lineups(&bin("input")?)),
        ("placement", "instances") => {
            let map: BTreeMap<u32, Vec<placement::Instance>> = placement::instances(
                &bin("input")?,
                case["stadium"].as_u64().unwrap_or(0) as usize,
            );
            to_value(map)
        }
        ("collision", "triangles") => to_value(collision::triangles(&bin("input")?)?),
        ("collision", "surface_name") => to_value(collision::surface_name(
            case["tag"].as_u64().unwrap_or(0) as u16,
        )),
        ("collision", "is_table") => to_value(collision::is_table(
            case["magic"].as_u64().unwrap_or(0) as u32,
        )),
        ("structview", "describe") => to_value(structview::describe(&bin("input")?)),
        ("structview", "guess_stride") => to_value(structview::guess_stride(
            &bin("input")?,
            case["limit"].as_u64().unwrap_or(5) as usize,
        )),
        ("structview", "column_kinds") => to_value(structview::column_kinds(
            &bin("input")?,
            case["stride"].as_u64().unwrap_or(16) as usize,
            case["rows"].as_u64().unwrap_or(256) as usize,
        )),
        _ => anyhow::bail!("no port for {module}.{func}"),
    }
}

#[test]
fn python_vectors_match() {
    let Some(dir) = std::env::var_os("MSSB_VECTORS").map(PathBuf::from) else {
        return;
    };
    let doc: Value =
        serde_json::from_slice(&std::fs::read(dir.join("vectors.json")).expect("vectors.json"))
            .expect("json");
    let cases = doc["cases"].as_array().expect("cases");
    let mut counts: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut failures: Vec<String> = Vec::new();
    for case in cases {
        let key = format!(
            "{}.{}",
            case["module"].as_str().unwrap_or(""),
            case["fn"].as_str().unwrap_or("")
        );
        let entry = counts.entry(key.clone()).or_default();
        entry.0 += 1;
        match (run(&dir, case), case.get("error")) {
            (Err(e), Some(_)) => {
                let _ = e;
                entry.1 += 1;
            }
            (Ok(v), None) => {
                if same(&v, &case["expect"]) {
                    entry.1 += 1;
                } else if failures.len() < 20 {
                    failures.push(format!("{key}: {case}\n   rust: {v}"));
                }
            }
            (Ok(v), Some(_)) => {
                if failures.len() < 20 {
                    failures.push(format!("{key}: Python raised, Rust returned {v}: {case}"));
                }
            }
            (Err(e), None) => {
                if failures.len() < 20 {
                    failures.push(format!("{key}: Rust error {e}: {case}"));
                }
            }
        }
    }
    for (k, (n, ok)) in &counts {
        eprintln!("{k}: {ok}/{n} match");
    }
    assert!(
        failures.is_empty(),
        "{} mismatches, first:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
