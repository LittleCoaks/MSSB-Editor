//! Checks dsp.rs and music/dtkadpcm.rs against vectors saved from the Python
//! backend (see crates/PORTING.md). Set `MSSB_VECTORS` to the folder holding
//! `manifest.json`; without it the test does nothing.

use std::path::{Path, PathBuf};

use mssb_core::dsp::{self, DspHeader};
use mssb_core::music::dtkadpcm;
use serde_json::Value;
use sha1::{Digest, Sha1};

fn hex(b: &[u8]) -> String {
    Sha1::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}

/// A float stored by the generator as its `repr()` string, or null.
fn float_of(v: &Value) -> Option<f64> {
    match v {
        Value::Null => None,
        Value::String(s) => Some(s.parse().expect("float repr")),
        other => panic!("expected float string, got {other}"),
    }
}

fn str_of(v: &Value) -> &str {
    v.as_str().expect("string")
}

fn u64_of(v: &Value) -> u64 {
    v.as_u64().expect("unsigned integer")
}

fn read(root: &Path, rel: &Value) -> Vec<u8> {
    std::fs::read(root.join(str_of(rel))).expect("vector input")
}

fn items<'a>(m: &'a Value, key: &str) -> &'a [Value] {
    m[key].as_array().map(|a| a.as_slice()).unwrap_or(&[])
}

fn pairs_bytes(p: &[(i16, i16)]) -> Vec<u8> {
    p.iter()
        .flat_map(|(l, r)| l.to_le_bytes().into_iter().chain(r.to_le_bytes()))
        .collect()
}

fn check_header(h: &DspHeader, e: &Value) {
    assert_eq!(h.sample_count as u64, u64_of(&e["sample_count"]));
    assert_eq!(h.nibble_count as u64, u64_of(&e["nibble_count"]));
    assert_eq!(h.sample_rate as u64, u64_of(&e["sample_rate"]));
    assert_eq!(h.loop_flag as u64, u64_of(&e["loop_flag"]));
    assert_eq!(h.format as u64, u64_of(&e["format"]));
    assert_eq!(h.loop_start as u64, u64_of(&e["loop_start"]));
    assert_eq!(h.loop_end as u64, u64_of(&e["loop_end"]));
    let coefs: Vec<i64> = e["coefs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_i64().unwrap())
        .collect();
    let ours: Vec<i64> = h.coefs.iter().map(|&c| c as i64).collect();
    assert_eq!(ours, coefs);
    assert_eq!(h.pred_scale as u64, u64_of(&e["pred_scale"]));
    assert_eq!(h.hist1 as i64, e["hist1"].as_i64().unwrap());
    assert_eq!(h.hist2 as i64, e["hist2"].as_i64().unwrap());
    assert_eq!(h.data_size(), u64_of(&e["data_size"]));
    assert_eq!(h.seconds(), float_of(&e["seconds"]).unwrap());
}

fn check_opt_header(h: Option<DspHeader>, e: &Value) {
    match (h, e.is_null()) {
        (None, true) => {}
        (Some(h), false) => check_header(&h, e),
        (got, _) => panic!("header mismatch: got {got:?}, expected {e}"),
    }
}

#[test]
fn matches_python_vectors() {
    let Some(root) = std::env::var_os("MSSB_VECTORS").map(PathBuf::from) else {
        return;
    };
    let manifest: Value =
        serde_json::from_slice(&std::fs::read(root.join("manifest.json")).expect("manifest.json"))
            .unwrap();

    let mut total = 0usize;
    let mut count = |kind: &str| total += items(&manifest, kind).len();
    for k in [
        "dtk_wav",
        "dtk_wav_stream",
        "dtk_wav_size",
        "dtk_seconds",
        "dtk_decode",
        "dtk_encode",
        "dsp_wav",
        "dsp_wav_stream",
        "dsp_wav_size",
        "parse_header",
        "find_dsp_streams",
        "wav_header",
    ] {
        count(k);
    }

    for v in items(&manifest, "dtk_wav") {
        let data = read(&root, &v["input"]);
        let max = float_of(&v["max_seconds"]);
        let w = dsp::dtk_wav(&data, max).unwrap();
        assert_eq!(hex(&w), str_of(&v["sha1"]), "dtk_wav {}", v["input"]);
        assert_eq!(w.len() as u64, u64_of(&v["len"]));
    }

    for v in items(&manifest, "dtk_wav_stream") {
        let data = read(&root, &v["input"]);
        let max = float_of(&v["max_seconds"]);
        let chunk = u64_of(&v["chunk_frames"]) as usize;
        let mut all = Vec::new();
        for c in dsp::dtk_wav_stream(&data, max, chunk).unwrap() {
            all.extend(c.unwrap());
        }
        assert_eq!(
            hex(&all),
            str_of(&v["sha1"]),
            "dtk_wav_stream {} chunk {chunk}",
            v["input"]
        );
        assert_eq!(all.len() as u64, u64_of(&v["len"]));
    }

    for v in items(&manifest, "dtk_wav_size") {
        let size = u64_of(&v["size"]) as usize;
        let got = dsp::dtk_wav_size(size, float_of(&v["max_seconds"])).unwrap();
        assert_eq!(got as u64, u64_of(&v["value"]));
    }

    for v in items(&manifest, "dtk_seconds") {
        let got = dsp::dtk_seconds(u64_of(&v["size"]) as usize);
        assert_eq!(got, float_of(&v["value"]).unwrap());
    }

    for v in items(&manifest, "dtk_decode") {
        let data = read(&root, &v["input"]);
        let pcm = dsp::dtk_decode(&data, None);
        assert_eq!(pcm.len() as u64 / 4, u64_of(&v["pairs"]));
        assert_eq!(hex(&pcm), str_of(&v["sha1"]), "dtk_decode {}", v["input"]);
        // the music codec decodes the same bytes the same way
        let pairs = dtkadpcm::decode(&data);
        assert_eq!(
            hex(&pairs_bytes(&pairs)),
            str_of(&v["sha1"]),
            "dtkadpcm::decode {}",
            v["input"]
        );
    }

    for v in items(&manifest, "dtk_encode") {
        let pcm = read(&root, &v["input"]);
        let samples: Vec<i32> = (0..pcm.len() / 2)
            .map(|k| i16::from_le_bytes([pcm[2 * k], pcm[2 * k + 1]]) as i32)
            .collect();
        let left: Vec<i32> = samples.iter().step_by(2).copied().collect();
        let right: Vec<i32> = samples.iter().skip(1).step_by(2).copied().collect();
        let adp = dtkadpcm::encode(&left, &right);
        assert_eq!(hex(&adp), str_of(&v["adp_sha1"]), "encode {}", v["input"]);
        assert_eq!(adp.len() as u64, u64_of(&v["adp_len"]));
        let dec = dtkadpcm::decode(&adp);
        assert_eq!(dec.len() as u64, u64_of(&v["decode_pairs"]));
        assert_eq!(
            hex(&pairs_bytes(&dec)),
            str_of(&v["decode_sha1"]),
            "round trip {}",
            v["input"]
        );
    }

    for v in items(&manifest, "dsp_wav") {
        let data = read(&root, &v["input"]);
        let pos = u64_of(&v["pos"]) as usize;
        let max = float_of(&v["max_seconds"]);
        let got = dsp::decode_stream(&data, pos, max);
        if v["error"].as_bool().unwrap() {
            assert!(got.is_err(), "dsp_wav should fail: {}", v["input"]);
        } else {
            let (_, w) = got.unwrap_or_else(|e| panic!("dsp_wav {}: {e}", v["input"]));
            assert_eq!(
                hex(&w),
                str_of(&v["sha1"]),
                "dsp_wav {} pos {pos}",
                v["input"]
            );
            assert_eq!(w.len() as u64, u64_of(&v["len"]));
        }
    }

    for v in items(&manifest, "dsp_wav_stream") {
        let data = read(&root, &v["input"]);
        let pos = u64_of(&v["pos"]) as usize;
        let max = float_of(&v["max_seconds"]);
        let chunk = u64_of(&v["chunk_frames"]) as usize;
        let mut all = Vec::new();
        let mut failed = false;
        match dsp::dsp_wav_stream(&data, pos, max, chunk) {
            Err(_) => failed = true,
            Ok(stream) => {
                for c in stream {
                    match c {
                        Ok(bytes) => all.extend(bytes),
                        Err(_) => {
                            failed = true;
                            break;
                        }
                    }
                }
            }
        }
        if v["error"].as_bool().unwrap() {
            assert!(failed, "dsp_wav_stream should fail: {}", v["input"]);
        } else {
            assert!(!failed, "dsp_wav_stream failed: {} pos {pos}", v["input"]);
            assert_eq!(
                hex(&all),
                str_of(&v["sha1"]),
                "dsp_wav_stream {} chunk {chunk}",
                v["input"]
            );
            assert_eq!(all.len() as u64, u64_of(&v["len"]));
        }
    }

    for v in items(&manifest, "dsp_wav_size") {
        let data = read(&root, &v["input"]);
        let pos = u64_of(&v["pos"]) as usize;
        let max = float_of(&v["max_seconds"]);
        let got = dsp::dsp_wav_size(&data, pos, max).unwrap();
        assert_eq!(
            got as u64,
            u64_of(&v["value"]),
            "dsp_wav_size {}",
            v["input"]
        );
    }

    for v in items(&manifest, "parse_header") {
        let data = read(&root, &v["input"]);
        let pos = u64_of(&v["pos"]) as usize;
        check_opt_header(dsp::parse_header(&data, pos), &v["expect"]);
    }

    for v in items(&manifest, "find_dsp_streams") {
        let data = read(&root, &v["input"]);
        let step = u64_of(&v["step"]) as usize;
        let limit = u64_of(&v["limit"]) as usize;
        let found = dsp::find_dsp_streams(&data, step, limit);
        let expect = v["expect"].as_array().unwrap();
        assert_eq!(
            found.len(),
            expect.len(),
            "find_dsp_streams {} step {step} limit {limit}",
            v["input"]
        );
        for ((pos, h), e) in found.iter().zip(expect) {
            assert_eq!(*pos as u64, u64_of(&e["pos"]));
            check_header(h, &e["header"]);
        }
    }

    for v in items(&manifest, "wav_header") {
        let pcm_len = u64_of(&v["pcm_len"]) as usize;
        let rate = u64_of(&v["rate"]) as u32;
        let ch = u64_of(&v["channels"]) as u16;
        match dsp::wav_header(pcm_len, rate, ch) {
            Err(_) => assert!(
                v["error"].as_bool().unwrap(),
                "wav_header {pcm_len} should not fail"
            ),
            Ok(h) => assert_eq!(hex_string(&h), str_of(&v["hex"])),
        }
    }

    eprintln!("dsp vectors: {total} checked, all match");
}

fn hex_string(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}
