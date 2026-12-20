//! Checks gx.rs and image.rs against Python reference vectors.
//!
//! `MSSB_VECTORS=<folder>` names the output of `gx-vectors/gen_vectors.py`
//! (a `manifest.json` and a `blobs/` folder). The test returns early when the
//! variable is unset, so CI skips it.

use mssb_core::{gx, image};
use serde_json::Value;
use sha1::{Digest, Sha1};
use std::collections::BTreeMap;
use std::path::PathBuf;

fn hex(data: &[u8]) -> String {
    Sha1::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Palette entries as the flat RGBA bytes the Python side hashes.
fn flat(pal: &[gx::Rgba]) -> Vec<u8> {
    pal.iter().flat_map(|c| c.iter().copied()).collect()
}

fn num(v: &Value, key: &str) -> usize {
    v[key]
        .as_u64()
        .unwrap_or_else(|| panic!("manifest field {key} missing")) as usize
}

fn opt_num(v: &Value, key: &str) -> Option<u32> {
    v[key].as_u64().map(|x| x as u32)
}

fn text(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap_or("").to_string()
}

struct Vectors {
    dir: PathBuf,
}

impl Vectors {
    fn blob(&self, name: &str) -> Vec<u8> {
        std::fs::read(self.dir.join("blobs").join(name))
            .unwrap_or_else(|e| panic!("blob {name}: {e}"))
    }

    fn blob_opt(&self, v: &Value, key: &str) -> Option<Vec<u8>> {
        v[key].as_str().map(|name| self.blob(name))
    }

    fn blob_req(&self, v: &Value, key: &str) -> Vec<u8> {
        self.blob_opt(v, key)
            .unwrap_or_else(|| panic!("manifest field {key} missing"))
    }
}

fn expect_eq(what: &str, got: &str, want: &str) -> Result<(), String> {
    if got == want {
        Ok(())
    } else {
        Err(format!("{what}: got {got}, python {want}"))
    }
}

fn check_decode(vecs: &Vectors, v: &Value) -> Result<(), String> {
    let fmt = num(v, "fmt") as u32;
    let w = num(v, "w");
    let h = num(v, "h");
    let data = vecs.blob_req(v, "data");
    let count = num(v, "tlut_count");
    let pal = match vecs.blob_opt(v, "tlut") {
        Some(tl) => {
            let tlut_fmt = opt_num(v, "tlut_fmt").ok_or("tlut without tlut_fmt")?;
            Some(gx::decode_tlut(&tl, tlut_fmt, count).map_err(|e| e.to_string())?)
        }
        None => None,
    };
    if let Some(want) = v["pal_sha1"].as_str() {
        let got = pal.as_ref().map(|p| hex(&flat(p))).unwrap_or_default();
        expect_eq("palette", &got, want)?;
    }
    let out = gx::decode(fmt, w, h, &data, pal.as_deref()).map_err(|e| e.to_string())?;
    expect_eq("decode", &hex(&out), &text(v, "sha1"))?;
    let kind = gx::composite_kind(&out).map_err(|e| e.to_string())?;
    expect_eq("composite of decode", kind, &text(v, "composite"))
}

fn check_tlut(vecs: &Vectors, v: &Value) -> Result<(), String> {
    let tlut_fmt = opt_num(v, "tlut_fmt").ok_or("tlut_fmt")?;
    let count = num(v, "count");
    if let Some(data) = vecs.blob_opt(v, "data") {
        let pal = gx::decode_tlut(&data, tlut_fmt, count).map_err(|e| e.to_string())?;
        return expect_eq("decode_tlut", &hex(&flat(&pal)), &text(v, "pal_sha1"));
    }
    let colours = vecs.blob_req(v, "colours");
    let colours: Vec<gx::Rgba> = colours
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| [c[0], c[1], c[2], c[3]])
        .collect();
    let enc = gx::encode_tlut(&colours, tlut_fmt, count).map_err(|e| e.to_string())?;
    expect_eq("encode_tlut", &hex(&enc), &text(v, "enc_sha1"))
}

fn check_encode(vecs: &Vectors, v: &Value) -> Result<(), String> {
    let rgba = vecs.blob_req(v, "rgba");
    if v["kind"].as_str() == Some("quantise") {
        let pal = gx::quantise(&rgba, num(v, "n")).map_err(|e| e.to_string())?;
        return expect_eq("quantise", &hex(&flat(&pal)), &text(v, "pal_sha1"));
    }
    let fmt = num(v, "fmt") as u32;
    let w = num(v, "w");
    let h = num(v, "h");
    match opt_num(v, "tlut_fmt") {
        None => {
            let enc = gx::encode(fmt, w, h, &rgba, None).map_err(|e| e.to_string())?;
            expect_eq("encode", &hex(&enc), &text(v, "sha1"))
        }
        Some(tlut_fmt) => {
            let count = num(v, "count");
            let pal = gx::make_palette(&rgba, fmt, tlut_fmt, count).map_err(|e| e.to_string())?;
            expect_eq("make_palette", &hex(&flat(&pal)), &text(v, "pal_sha1"))?;
            let tl = gx::encode_tlut(&pal, tlut_fmt, count).map_err(|e| e.to_string())?;
            expect_eq("encode_tlut (palette)", &hex(&tl), &text(v, "tlut_sha1"))?;
            let enc = gx::encode(fmt, w, h, &rgba, Some(&pal)).map_err(|e| e.to_string())?;
            expect_eq("encode (palette)", &hex(&enc), &text(v, "sha1"))
        }
    }
}

fn check_composite(vecs: &Vectors, v: &Value) -> Result<(), String> {
    let rgba = vecs.blob_req(v, "rgba");
    let kind = gx::composite_kind(&rgba).map_err(|e| e.to_string())?;
    expect_eq("composite_kind", kind, &text(v, "kind"))
}

fn check_png(vecs: &Vectors, v: &Value) -> Result<(), String> {
    let file = vecs.blob_req(v, "file");
    let got = image::read_png(&file);
    if v["error"].as_bool() == Some(true) {
        return match got {
            Err(_) => Ok(()),
            Ok((w, h, _)) => Err(format!("read_png accepted a file python rejects ({w}x{h})")),
        };
    }
    let (w, h, rgba) = got.map_err(|e| format!("read_png: {e}"))?;
    if w != num(v, "w") || h != num(v, "h") {
        return Err(format!(
            "read_png size {w}x{h}, python {}x{}",
            num(v, "w"),
            num(v, "h")
        ));
    }
    expect_eq("read_png", &hex(&rgba), &text(v, "sha1"))
}

fn check_resize(vecs: &Vectors, v: &Value) -> Result<(), String> {
    let rgba = vecs.blob_req(v, "rgba");
    let w = num(v, "w");
    let h = num(v, "h");
    if v["halve"].as_bool() == Some(true) {
        let (out, mw, mh) = image::halve(&rgba, w, h).map_err(|e| e.to_string())?;
        if mw != num(v, "mw") || mh != num(v, "mh") {
            return Err(format!("halve size {mw}x{mh}"));
        }
        return expect_eq("halve", &hex(&out), &text(v, "sha1"));
    }
    let out = image::resize(&rgba, w, h, num(v, "nw"), num(v, "nh")).map_err(|e| e.to_string())?;
    expect_eq("resize", &hex(&out), &text(v, "sha1"))
}

#[test]
fn gx_and_png_match_python_vectors() {
    let Some(dir) = std::env::var_os("MSSB_VECTORS") else {
        return;
    };
    let dir = PathBuf::from(dir);
    let manifest: Value = serde_json::from_slice(
        &std::fs::read(dir.join("manifest.json")).expect("manifest.json in MSSB_VECTORS"),
    )
    .expect("manifest.json parses");
    let vecs = Vectors { dir };

    let mut fails: Vec<String> = Vec::new();
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut run = |section: &str, key: String, res: Result<(), String>| {
        *counts.entry(format!("{section} {key}")).or_default() += 1;
        if let Err(e) = res {
            fails.push(format!("{section} {key}: {e}"));
        }
    };

    for v in manifest["decode"].as_array().into_iter().flatten() {
        let key = format!(
            "{} {} {}",
            v["fmt_name"].as_str().unwrap_or("?"),
            text(v, "src"),
            if v["tlut"].is_null() { "" } else { "tlut" }
        );
        run("decode", key.trim_end().to_string(), check_decode(&vecs, v));
    }
    for v in manifest["tlut"].as_array().into_iter().flatten() {
        run("tlut", text(v, "tlut_fmt"), check_tlut(&vecs, v));
    }
    for v in manifest["encode"].as_array().into_iter().flatten() {
        let key = if v["kind"].as_str() == Some("quantise") {
            "quantise".to_string()
        } else {
            format!(
                "{} {}",
                gx::FORMAT_NAMES
                    .iter()
                    .find(|(f, _)| *f as u64 == v["fmt"].as_u64().unwrap_or(999))
                    .map(|(_, n)| *n)
                    .unwrap_or("?"),
                text(v, "src")
            )
        };
        run("encode", key, check_encode(&vecs, v));
    }
    for v in manifest["composite"].as_array().into_iter().flatten() {
        run("composite", text(v, "kind"), check_composite(&vecs, v));
    }
    for v in manifest["png"].as_array().into_iter().flatten() {
        let key = if v["error"].as_bool() == Some(true) {
            "error".to_string()
        } else {
            format!("ctype{} d{} {}", v["ctype"], v["depth"], text(v, "src"))
        };
        run("png", key, check_png(&vecs, v));
    }
    for v in manifest["resize"].as_array().into_iter().flatten() {
        let key = if v["halve"].as_bool() == Some(true) {
            "halve"
        } else {
            "resize"
        };
        run("resize", key.to_string(), check_resize(&vecs, v));
    }

    let total: usize = counts.values().sum();
    for (k, n) in &counts {
        eprintln!("{k}: {n}");
    }
    eprintln!("checked {total} vectors, {} differ", fails.len());
    assert!(
        fails.is_empty(),
        "{} vectors differ from Python:\n{}",
        fails.len(),
        fails
            .iter()
            .take(60)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}
