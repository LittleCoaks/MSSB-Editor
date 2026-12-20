//! Checks music::{dtkadpcm, audioin, installer, status} against the Python output.
//!
//! Reads the folder named by MSSB_VECTORS. It is made by the Python script
//! music-install-vectors/gen_music_install.py (not in the repo: it copies stock
//! tracks from the retail disc). The test does nothing when the variable is unset.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use mssb_core::music::{audioin, dtkadpcm, installer};
use serde_json::{json, Value};
use sha1::{Digest, Sha1};

fn vectors() -> Option<PathBuf> {
    env::var_os("MSSB_VECTORS").map(PathBuf::from)
}

fn read_json(p: &Path) -> Value {
    serde_json::from_slice(&fs::read(p).expect("read json")).expect("parse json")
}

fn read_i32(p: &Path) -> Vec<i32> {
    fs::read(p)
        .expect("read i32 file")
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| i32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

fn read_pairs(p: &Path) -> Vec<(i16, i16)> {
    fs::read(p)
        .expect("read i16 file")
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| {
            (
                i16::from_le_bytes([c[0], c[1]]),
                i16::from_le_bytes([c[2], c[3]]),
            )
        })
        .collect()
}

fn pack_pairs(pairs: &[(i16, i16)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(pairs.len() * 4);
    for (l, r) in pairs {
        out.extend_from_slice(&l.to_le_bytes());
        out.extend_from_slice(&r.to_le_bytes());
    }
    out
}

fn sha1_hex(bytes: &[u8]) -> String {
    Sha1::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn s(v: &Value, key: &str) -> String {
    v[key].as_str().expect(key).to_string()
}

/// Numbers as f64, so Python's `0` and Rust's `0.0` compare equal.
fn norm(v: &Value) -> Value {
    match v {
        Value::Number(n) => n.as_f64().map(|f| json!(f)).unwrap_or_else(|| v.clone()),
        Value::Array(a) => Value::Array(a.iter().map(norm).collect()),
        Value::Object(m) => Value::Object(m.iter().map(|(k, x)| (k.clone(), norm(x))).collect()),
        _ => v.clone(),
    }
}

/// Forward-slash path relative to `base`, as the Python vectors store it.
fn rel_of(base: &Path, p: &Path) -> String {
    p.strip_prefix(base)
        .expect("under base")
        .to_string_lossy()
        .replace('\\', "/")
}

/// A fresh copy of a folder tree, for an install to write into.
fn copy_tree(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let to = dst.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &to);
        } else {
            fs::copy(entry.path(), to).unwrap();
        }
    }
}

fn scratch(name: &str) -> PathBuf {
    let d = env::temp_dir().join(format!("mssb-vec-music-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    d
}

#[test]
fn resample_matches_python() {
    let Some(v) = vectors() else { return };
    let c = read_json(&v.join("music_install").join("cases.json"));
    let mut worst = 0i64;
    let mut n = 0;
    for case in c["resample"].as_array().unwrap() {
        let input = read_i32(&v.join(s(case, "input")));
        let want = read_i32(&v.join(s(case, "output")));
        let src = case["src"].as_u64().unwrap() as u32;
        let dst = case["dst"].as_u64().unwrap() as u32;
        let got = dtkadpcm::resample(&input, src, dst).unwrap();
        assert_eq!(got.len(), want.len(), "{}: length", s(case, "name"));
        let diff = got
            .iter()
            .zip(&want)
            .map(|(a, b)| (i64::from(*a) - i64::from(*b)).abs())
            .max()
            .unwrap_or(0);
        worst = worst.max(diff);
        assert_eq!(diff, 0, "{}: max sample difference {diff}", s(case, "name"));
        n += 1;
    }
    eprintln!("resample: checked {n} vectors, max sample difference {worst}");
}

#[test]
fn wav_read_matches_python() {
    let Some(v) = vectors() else { return };
    let c = read_json(&v.join("music_install").join("cases.json"));
    let mut bad = Vec::new();
    let cases = c["wav_read"].as_array().unwrap();
    for case in cases {
        let file = v.join(s(case, "file"));
        let want = &case["expect"];
        let got = dtkadpcm::read_wav(&file);
        if want.get("error").is_some() {
            if got.is_ok() {
                bad.push(format!("{}: expected an error", s(case, "file")));
            }
            continue;
        }
        match got {
            Err(e) => bad.push(format!("{}: {e}", s(case, "file"))),
            Ok((l, r, rate)) => {
                if rate != want["rate"].as_u64().unwrap() as u32 {
                    bad.push(format!("{}: rate", s(case, "file")));
                }
                if l != read_i32(&v.join(s(want, "left")))
                    || r != read_i32(&v.join(s(want, "right")))
                {
                    bad.push(format!("{}: samples", s(case, "file")));
                }
            }
        }
    }
    eprintln!("wav read: checked {} vectors", cases.len());
    assert!(bad.is_empty(), "mismatches:\n{}", bad.join("\n"));
}

#[test]
fn wav_write_matches_python() {
    let Some(v) = vectors() else { return };
    let c = read_json(&v.join("music_install").join("cases.json"));
    let out = scratch("wav_write");
    fs::create_dir_all(&out).unwrap();
    let cases = c["wav_write"].as_array().unwrap();
    let mut checked = 0;
    for case in cases {
        let l = read_i32(&v.join(s(case, "left")));
        let r = read_i32(&v.join(s(case, "right")));
        let rate = case["rate"].as_u64().unwrap() as u32;
        if case.get("error").is_some() {
            let p = out.join("overflow.wav");
            assert!(dtkadpcm::write_wav(&p, &l, &r, rate).is_err());
            checked += 1;
            continue;
        }
        let p = out.join(format!("w_{checked}.wav"));
        dtkadpcm::write_wav(&p, &l, &r, rate).unwrap();
        let want = fs::read(v.join(s(case, "file"))).unwrap();
        assert_eq!(
            fs::read(&p).unwrap(),
            want,
            "{}: bytes differ",
            s(case, "file")
        );
        checked += 1;
    }
    let _ = fs::remove_dir_all(&out);
    eprintln!("wav write: checked {checked} vectors");
}

#[test]
fn encode_and_decode_match_python() {
    let Some(v) = vectors() else { return };
    let c = read_json(&v.join("music_install").join("cases.json"));
    let mut bad = Vec::new();
    let mut n = 0;

    for case in c["encode"].as_array().unwrap() {
        let l = read_i32(&v.join(s(case, "left")));
        let r = read_i32(&v.join(s(case, "right")));
        let adp = dtkadpcm::encode(&l, &r);
        if adp.len() as u64 != case["len"].as_u64().unwrap() || sha1_hex(&adp) != s(case, "sha1") {
            bad.push(format!("encode {}", s(case, "name")));
        }
        n += 1;
    }
    for case in c["encode_wav_file"].as_array().unwrap() {
        let adp = dtkadpcm::encode_wav_file(&v.join(s(case, "file")), None).unwrap();
        if adp.len() as u64 != case["len"].as_u64().unwrap() || sha1_hex(&adp) != s(case, "sha1") {
            bad.push(format!("encode_wav_file {}", s(case, "file")));
        }
        n += 1;
    }
    for case in c["decode"].as_array().unwrap() {
        let data = fs::read(v.join(s(case, "file"))).unwrap();
        let pcm = dtkadpcm::decode(&data);
        if pcm.len() as u64 != case["frames"].as_u64().unwrap()
            || sha1_hex(&pack_pairs(&pcm)) != s(case, "sha1")
        {
            bad.push(format!("decode {}", s(case, "file")));
        }
        n += 1;
    }
    let dw = &c["decode_to_wav"];
    let out = scratch("decode_wav.wav");
    fs::create_dir_all(out.parent().unwrap()).unwrap();
    let frames = dtkadpcm::decode_to_wav(&v.join(s(dw, "file")), &out).unwrap();
    if frames as u64 != dw["frames"].as_u64().unwrap()
        || sha1_hex(&fs::read(&out).unwrap()) != s(dw, "sha1")
    {
        bad.push("decode_to_wav".into());
    }
    let _ = fs::remove_file(&out);
    n += 1;

    eprintln!("encode/decode: checked {n} vectors");
    assert!(bad.is_empty(), "mismatches:\n{}", bad.join("\n"));
}

#[test]
fn audioin_matches_python() {
    let Some(v) = vectors() else { return };
    let c = read_json(&v.join("music_install").join("cases.json"));
    let cases = c["audioin"].as_array().unwrap();

    // extension rules
    for (name, want) in c["is_wav"].as_object().unwrap() {
        assert_eq!(
            audioin::is_wav(Path::new(&format!("x/{name}"))),
            want.as_bool().unwrap(),
            "is_wav {name}"
        );
    }
    for (name, want) in c["needs_backend"].as_object().unwrap() {
        assert_eq!(
            audioin::needs_backend(Path::new(&format!("x/{name}"))),
            want.as_bool().unwrap()
        );
    }
    let dialog: Vec<(String, String)> = c["file_dialog_types"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| {
            (
                t[0].as_str().unwrap().to_string(),
                t[1].as_str().unwrap().to_string(),
            )
        })
        .collect();
    let ours: Vec<(String, String)> = audioin::file_dialog_types()
        .into_iter()
        .map(|(a, b)| (a.to_string(), b))
        .collect();
    assert_eq!(ours, dialog, "file dialog types");

    let mut worst_load = 0i64;
    for case in cases {
        let file = v.join(s(case, "file"));
        let name = s(case, "file");

        // probe: the rate and channels must match exactly, length to a millisecond
        let want = &case["probe"];
        match audioin::probe(&file) {
            None => assert!(want.is_null(), "{name}: probe gave nothing"),
            Some(p) => {
                assert_eq!(
                    p.rate as u64,
                    want["rate"].as_u64().unwrap(),
                    "{name}: probe rate"
                );
                assert_eq!(
                    p.channels as u64,
                    want["channels"].as_u64().unwrap(),
                    "{name}: channels"
                );
                let secs = want["seconds"].as_f64().unwrap();
                assert!(
                    (p.seconds - secs).abs() < 1e-3,
                    "{name}: seconds {} vs {secs}",
                    p.seconds
                );
            }
        }

        // load: compare with the Python miniaudio decode
        let Some(mini) = case.get("miniaudio").filter(|m| m.get("frames").is_some()) else {
            continue;
        };
        let (l, r, rate) = audioin::load(&file).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(rate as u64, mini["rate"].as_u64().unwrap(), "{name}: rate");
        let want_pairs = read_pairs(&v.join(s(mini, "samples")));
        let got_pairs: Vec<(i16, i16)> = l
            .iter()
            .zip(&r)
            .map(|(a, b)| (*a as i16, *b as i16))
            .collect();
        let frames_diff = got_pairs.len() as i64 - want_pairs.len() as i64;
        assert_eq!(frames_diff, 0, "{name}: sample count");
        let max_diff = got_pairs
            .iter()
            .zip(&want_pairs)
            .map(|(a, b)| {
                (i64::from(a.0) - i64::from(b.0))
                    .abs()
                    .max((i64::from(a.1) - i64::from(b.1)).abs())
            })
            .max()
            .unwrap_or(0);
        // Stereo and mono decodes agree to a couple of LSB. Multichannel files use a
        // different downmix (see audioin.rs), so they are reported, not bounded.
        if case["probe"]["channels"].as_u64().unwrap() <= 2 {
            assert!(max_diff <= 2, "{name}: max sample difference {max_diff}");
        }
        worst_load = worst_load.max(max_diff);
        eprintln!(
            "audioin {name}: frames {} vs {} (diff {frames_diff}), max sample diff {max_diff}",
            got_pairs.len(),
            want_pairs.len()
        );
    }
    eprintln!(
        "audioin: checked {} files, worst sample difference {worst_load}",
        cases.len()
    );
}

#[test]
fn status_matches_python() {
    let Some(v) = vectors() else { return };
    let c = read_json(&v.join("music_install").join("cases.json"));
    let root = v.join(s(&c["status_before"], "root"));
    let got = mssb_core::music::status(&root).unwrap();
    let got_rows: Vec<Value> = got
        .iter()
        .map(|r| serde_json::to_value(r).unwrap())
        .collect();
    let want = Value::Array(c["status_before"]["rows"].as_array().unwrap().clone());
    assert_eq!(norm(&Value::Array(got_rows)), norm(&want), "status rows");

    let listing: BTreeMap<String, u64> = c["status_listing"]["files"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.clone(), v.as_u64().unwrap()))
        .collect();
    let rows: Vec<Value> = mssb_core::music::status_from_listing(&listing)
        .iter()
        .map(|r| serde_json::to_value(r).unwrap())
        .collect();
    assert_eq!(
        norm(&Value::Array(rows)),
        norm(&c["status_listing"]["rows"]),
        "status_from_listing rows"
    );
    eprintln!("status: checked 2 listings of {} tracks", got.len());
}

#[test]
fn installer_matches_python() {
    let Some(v) = vectors() else { return };
    let c = read_json(&v.join("music_install").join("cases.json"));
    let src_root = v.join(s(&c["status_before"], "root"));
    let mut bad = Vec::new();
    let cases = c["installer"].as_array().unwrap();

    for case in cases {
        let name = s(case, "name");
        let work = scratch(&format!("inst-{name}"));
        copy_tree(&src_root, &work);
        let audio = v.join(s(case, "audio"));
        let target = s(case, "target");
        let pad = case["pad"].as_bool().unwrap();

        let res = installer::install(&audio, &work, &target, None, true, pad);
        if let Some(err) = case.get("error") {
            match res {
                Err(e) => {
                    if e.to_string() != err.as_str().unwrap() {
                        bad.push(format!("{name}: error text {e}"));
                    }
                }
                Ok(_) => bad.push(format!("{name}: expected an error")),
            }
            let _ = fs::remove_dir_all(&work);
            continue;
        }
        let res = match res {
            Ok(r) => r,
            Err(e) => {
                bad.push(format!("{name}: {e}"));
                let _ = fs::remove_dir_all(&work);
                continue;
            }
        };

        // the result, with paths relative to the work folder as the Python vectors store them
        let mut got = serde_json::to_value(&res).unwrap();
        got["destination"] = json!(rel_of(&work, &res.destination));
        got["backup"] = match &res.backup {
            Some(b) => json!(rel_of(&work, b)),
            None => Value::Null,
        };
        got["dol"] = match &res.dol {
            Some(d) => json!(rel_of(&work, d)),
            None => Value::Null,
        };
        if norm(&got) != norm(&case["result"]) {
            bad.push(format!(
                "{name}: result\n got  {got}\n want {}",
                case["result"]
            ));
        }

        let installed = fs::read(work.join("snd").join("my_snd_h").join(&target)).unwrap();
        if sha1_hex(&installed) != s(case, "target_sha1") {
            // Compressed sources decode to samples that differ by a LSB or so, which
            // changes some ADPCM bytes. Compare against the Python file and report.
            let py = v
                .join("music_install/installer")
                .join(format!("work_{name}"))
                .join("snd/my_snd_h")
                .join(&target);
            let want = fs::read(&py).expect("python work file");
            let audio = s(case, "audio");
            let lossless = audio.ends_with(".wav") || audio.ends_with(".flac");
            let differing = installed.iter().zip(&want).filter(|(a, b)| a != b).count();
            eprintln!(
                "installer {name}: {differing} of {} installed bytes differ from Python (decoder difference)",
                want.len()
            );
            if lossless || installed.len() != want.len() {
                bad.push(format!("{name}: installed file bytes"));
            }
        }
        let rows: Vec<Value> = mssb_core::music::status(&work)
            .unwrap()
            .iter()
            .map(|r| serde_json::to_value(r).unwrap())
            .collect();
        if norm(&Value::Array(rows)) != norm(&case["status_after"]) {
            bad.push(format!("{name}: status after install"));
        }

        if let Some(restored) = case.get("restored_sha1") {
            installer::restore_backup(&work, &target).unwrap();
            let back = fs::read(work.join("snd").join("my_snd_h").join(&target)).unwrap();
            if sha1_hex(&back) != restored.as_str().unwrap() {
                bad.push(format!("{name}: restored bytes"));
            }
            let rows: Vec<Value> = mssb_core::music::status(&work)
                .unwrap()
                .iter()
                .map(|r| serde_json::to_value(r).unwrap())
                .collect();
            if norm(&Value::Array(rows)) != norm(&case["restored_status"]) {
                bad.push(format!("{name}: status after restore"));
            }
        }
        let _ = fs::remove_dir_all(&work);
    }
    eprintln!("installer: checked {} installs", cases.len());
    assert!(bad.is_empty(), "mismatches:\n{}", bad.join("\n"));
}
