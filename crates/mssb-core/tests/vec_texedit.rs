//! Checks texedit.rs and rebase.rs against Python reference vectors.
//!
//! `MSSB_VECTORS=<folder>` names the output of the texedit generator (a
//! `manifest.json` and a `blobs/` folder). Each case holds the entry bytes, the
//! replacement PNG, the texture index and `resize`, and then either the new
//! entry bytes plus the summary dict, or the fact that Python refused it.
//! The test returns early when the variable is unset, so CI skips it.

use mssb_core::{formats, texedit};
use serde_json::Value;
use std::path::PathBuf;

fn load(dir: &std::path::Path, name: &str) -> Vec<u8> {
    let p = dir.join("blobs").join(name);
    std::fs::read(&p).unwrap_or_else(|e| panic!("reading {}: {e}", p.display()))
}

#[test]
fn texedit_matches_python() {
    let Some(dir) = std::env::var_os("MSSB_VECTORS").map(PathBuf::from) else {
        return;
    };
    let manifest: Value =
        serde_json::from_slice(&std::fs::read(dir.join("manifest.json")).expect("manifest.json"))
            .expect("manifest.json is JSON");
    let cases = manifest["cases"].as_array().expect("cases");
    let mut ok = 0usize;
    let mut refused = 0usize;
    let mut textures = std::collections::BTreeSet::new();
    let mut failures = Vec::new();

    for case in cases {
        let name = case["name"].as_str().unwrap_or("?").to_string();
        let data = load(&dir, case["data"].as_str().unwrap());
        let png = load(&dir, case["png"].as_str().unwrap());
        let n = case["n"].as_i64().unwrap();
        let resize = case["resize"].as_bool().unwrap();
        let fi = match formats::identify(&data) {
            Ok(fi) => fi,
            Err(e) => {
                failures.push(format!("{name}: identify failed: {e}"));
                continue;
            }
        };

        // the target texture must be the same one Python picked
        if let Some(want) = case["target"].as_array() {
            let all = fi.all_textures();
            let got = usize::try_from(n)
                .ok()
                .and_then(|i| all.get(i))
                .map(|(_, t)| serde_json::json!([t.width, t.height, t.fmt, t.mips, t.tlut_count]));
            if got.as_ref() != Some(&Value::Array(want.clone())) {
                failures.push(format!("{name}: target texture {got:?}, Python {want:?}"));
                continue;
            }
        }
        textures.insert(case["data"].as_str().unwrap().to_string() + &n.to_string());

        let result = texedit::replace_texture(&data, &fi, n, &png, resize);
        match (&case["error"], result) {
            (Value::String(_), Err(_)) => refused += 1,
            (Value::String(kind), Ok(_)) => {
                failures.push(format!(
                    "{name}: Python refused ({kind}) but Rust wrote the replacement"
                ));
            }
            (Value::Null, Err(e)) => {
                failures.push(format!("{name}: Rust refused: {e}"));
            }
            (Value::Null, Ok((out, info))) => {
                let want_out = load(&dir, case["out"].as_str().unwrap());
                if out != want_out {
                    let first = out
                        .iter()
                        .zip(&want_out)
                        .position(|(a, b)| a != b)
                        .unwrap_or(out.len().min(want_out.len()));
                    failures.push(format!(
                        "{name}: bytes differ (lengths {} vs {}, first difference at {first:#x})",
                        out.len(),
                        want_out.len()
                    ));
                } else if info.as_dict() != case["info"] {
                    failures.push(format!(
                        "{name}: summary {} vs {}",
                        info.as_dict(),
                        case["info"]
                    ));
                } else {
                    ok += 1;
                }
            }
            (other, _) => panic!("manifest error field has unexpected value {other}"),
        }
    }

    eprintln!(
        "texedit vectors: {} cases, {ok} replaced identically, {refused} refused as Python does, {} texture picks",
        cases.len(),
        textures.len()
    );
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert_eq!(ok + refused, cases.len());
}
