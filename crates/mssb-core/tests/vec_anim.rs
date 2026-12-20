//! anim.rs and handpose.rs against the Python backend (zzzzdat/anim.py,
//! zzzzdat/handpose.py, zzzzdat/c3.py parse_actor).
//!
//! Reads the folder named by `MSSB_VECTORS`, written by `anim-vectors/gen.py`
//! outside this repo from the retail disc: `cases.jsonl` (one JSON case per
//! line) and `inputs/<entry id>.bin` (the decompressed entry bytes). Floats
//! are strings holding Python's repr(), so every value is compared as the
//! same f64 bit pattern. Skips when the variable is unset.

use std::io::{BufRead, BufReader};
use std::path::Path;

use mssb_core::anim::{self, Bank, Bone, Mat4, Skin};
use mssb_core::handpose;
use serde_json::Value;

#[derive(Default, Debug)]
struct Counts {
    pred: usize,
    bank: usize,
    bank_none: usize,
    bank_keys: usize,
    actor: usize,
    actor_none: usize,
    skin: usize,
    skin_none: usize,
    poses: usize,
    floats: usize,
}

fn float(v: &Value) -> f64 {
    let s = v.as_str().expect("float written as a string");
    s.parse::<f64>()
        .unwrap_or_else(|_| panic!("bad float text {s:?}"))
}

fn same(got: f64, want: &Value, what: &str, counts: &mut Counts) {
    let w = float(want);
    counts.floats += 1;
    assert_eq!(
        got.to_bits(),
        w.to_bits(),
        "{what}: rust {got:?} python {w:?}"
    );
}

/// A Python list of floats, or null.
fn same_opt(got: Option<&[f64]>, want: &Value, what: &str, counts: &mut Counts) {
    match (got, want.as_array()) {
        (None, None) if want.is_null() => {}
        (Some(g), Some(w)) => {
            assert_eq!(g.len(), w.len(), "{what}: length");
            for (i, (a, b)) in g.iter().zip(w.iter()).enumerate() {
                same(*a, b, &format!("{what}[{i}]"), counts);
            }
        }
        _ => panic!("{what}: one side is missing (python {want})"),
    }
}

fn same_mat(got: Option<&Mat4>, want: &Value, what: &str, counts: &mut Counts) {
    match got {
        None => assert!(want.is_null(), "{what}: python has a matrix"),
        Some(m) => {
            let rows = want.as_array().expect("matrix rows");
            for (i, row) in m.iter().enumerate() {
                same_opt(
                    Some(row.as_slice()),
                    &rows[i],
                    &format!("{what}[{i}]"),
                    counts,
                );
            }
        }
    }
}

/// The canonical binary form the vector generator hashes (see anim-vectors/gen.py `bank_digest`).
fn bank_digest(b: &Bank) -> (usize, usize, usize, String) {
    use sha1::{Digest, Sha1};
    let mut buf: Vec<u8> = Vec::new();
    let (mut tracks, mut keys) = (0, 0);
    buf.extend((b.skipped as u32).to_be_bytes());
    buf.extend((b.sequences.len() as u32).to_be_bytes());
    for s in &b.sequences {
        let nm = s.name.as_bytes();
        buf.extend((nm.len() as u32).to_be_bytes());
        buf.extend(nm);
        buf.extend(s.duration().to_be_bytes());
        buf.extend((s.tracks.len() as u32).to_be_bytes());
        tracks += s.tracks.len();
        for t in &s.tracks {
            buf.extend(t.bone.to_be_bytes());
            buf.extend(t.duration.to_be_bytes());
            buf.push(u8::from(t.quat_step));
            buf.push(u8::from(t.trans_step));
            buf.extend((t.keys.len() as u32).to_be_bytes());
            keys += t.keys.len();
            for k in &t.keys {
                buf.extend(k.time.to_be_bytes());
                let fields: [Option<&[f64]>; 3] = [
                    k.quat.as_ref().map(|a| a.as_slice()),
                    k.trans.as_ref().map(|a| a.as_slice()),
                    k.scale.as_ref().map(|a| a.as_slice()),
                ];
                for f in fields {
                    match f {
                        None => buf.push(0),
                        Some(vals) => {
                            buf.push(1);
                            for v in vals {
                                buf.extend(v.to_be_bytes());
                            }
                        }
                    }
                }
            }
        }
    }
    let hex: String = Sha1::digest(&buf)
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect();
    (tracks, keys, b.sequences.len(), hex)
}

fn check_bank(got: &Bank, want: &Value, counts: &mut Counts) {
    let (tracks, keys, seqs, hex) = bank_digest(got);
    assert_eq!(
        got.skipped as u64,
        want["skipped"].as_u64().expect("skipped"),
        "skipped"
    );
    assert_eq!(
        seqs as u64,
        want["sequences"].as_u64().expect("sequences"),
        "sequence count"
    );
    assert_eq!(
        tracks as u64,
        want["tracks"].as_u64().expect("tracks"),
        "track count"
    );
    assert_eq!(
        keys as u64,
        want["keys"].as_u64().expect("keys"),
        "key count"
    );
    assert_eq!(
        hex,
        want["sha1"].as_str().expect("sha1"),
        "bank digest ({seqs} sequences, {tracks} tracks, {keys} keys)"
    );
    counts.bank_keys += keys;
}

fn check_bone(got: &Bone, want: &Value, counts: &mut Counts) {
    let what = format!("bone at {}", got.offset);
    assert_eq!(
        u64::from(got.offset),
        want["offset"].as_u64().expect("offset"),
        "{what}: offset"
    );
    assert_eq!(
        u64::from(got.id),
        want["id"].as_u64().expect("id"),
        "{what}: id"
    );
    assert_eq!(
        u64::from(got.parent),
        want["parent"].as_u64().expect("parent"),
        "{what}: parent"
    );
    let geo = want["geo"].as_u64().map(|g| g as u16);
    assert_eq!(got.geo, geo, "{what}: geo");
    assert_eq!(
        got.inherit,
        want["inherit"].as_bool().expect("inherit"),
        "{what}: inherit"
    );
    same_opt(
        Some(got.scale.as_slice()),
        &want["scale"],
        &format!("{what} scale"),
        counts,
    );
    same_opt(
        Some(got.quat.as_slice()),
        &want["quat"],
        &format!("{what} quat"),
        counts,
    );
    same_opt(
        Some(got.trans.as_slice()),
        &want["trans"],
        &format!("{what} trans"),
        counts,
    );
    same_mat(
        got.world.as_ref(),
        &want["world"],
        &format!("{what} world"),
        counts,
    );
    assert_eq!(
        u64::from(got.children),
        want["children"].as_u64().expect("children"),
        "{what}: children"
    );
    assert_eq!(
        u64::from(got.next),
        want["next"].as_u64().expect("next"),
        "{what}: next"
    );
}

fn check_skin(got: &Skin, want: &Value) {
    assert_eq!(
        got.vertex_count as u64,
        want["vertex_count"].as_u64().expect("vertex_count"),
        "vertex_count"
    );
    let lists = want["weights"].as_array().expect("weights");
    assert_eq!(
        got.weights.len(),
        lists.len(),
        "vertex count of the weight map"
    );
    // the map's order is part of the result (fill_weight_gaps reads it)
    for ((v, list), entry) in got.weights.iter().zip(lists) {
        assert_eq!(
            *v as u64,
            entry[0].as_u64().expect("vertex"),
            "vertex key order"
        );
        let pairs = entry[1].as_array().expect("pairs");
        assert_eq!(list.len(), pairs.len(), "vertex {v}: influence count");
        for ((bone, w), pair) in list.iter().zip(pairs) {
            assert_eq!(
                u64::from(*bone),
                pair[0].as_u64().expect("bone"),
                "vertex {v}: bone"
            );
            assert_eq!(
                w.to_bits(),
                float(&pair[1]).to_bits(),
                "vertex {v}: weight {w:?}"
            );
        }
    }
}

fn read_file(path: &Path) -> Vec<u8> {
    std::fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

#[test]
fn matches_python_vectors() {
    let Some(dir) = std::env::var_os("MSSB_VECTORS") else {
        eprintln!("MSSB_VECTORS is not set; skipping the anim/handpose vectors");
        return;
    };
    let dir = Path::new(&dir);
    let file = std::fs::File::open(dir.join("cases.jsonl")).expect("cases.jsonl");
    let mut counts = Counts::default();
    let mut data_for: Option<(u64, Vec<u8>)> = None;
    for line in BufReader::new(file).lines() {
        let line = line.expect("read line");
        let case: Value = serde_json::from_str(&line).expect("case JSON");
        let entry = case["entry"].as_u64().expect("entry id");
        if data_for.as_ref().map(|(id, _)| *id) != Some(entry) {
            let bytes = read_file(&dir.join("inputs").join(format!("{entry}.bin")));
            data_for = Some((entry, bytes));
        }
        let data = &data_for.as_ref().expect("entry data").1;
        let base = case["base"].as_u64().unwrap_or(0) as usize;
        let kind = case["kind"].as_str().expect("kind");
        let what = format!("entry {entry} base {base:#x} {kind}");
        match kind {
            "pred" => {
                for p in case["preds"].as_array().expect("preds") {
                    let b = p["base"].as_u64().expect("base") as usize;
                    assert_eq!(
                        anim::is_bank(data, b),
                        p["is_bank"].as_bool().expect("is_bank"),
                        "{what}: is_bank at {b:#x}"
                    );
                    assert_eq!(
                        anim::is_actor(data, b),
                        p["is_actor"].as_bool().expect("is_actor"),
                        "{what}: is_actor at {b:#x}"
                    );
                    assert_eq!(
                        anim::is_skin(data, b),
                        p["is_skin"].as_bool().expect("is_skin"),
                        "{what}: is_skin at {b:#x}"
                    );
                    counts.pred += 1;
                }
            }
            "bank" => {
                counts.bank += 1;
                match anim::parse_bank(data, base) {
                    None => {
                        assert!(case["expect"].is_null(), "{what}: rust has no bank");
                        counts.bank_none += 1;
                    }
                    Some(b) => check_bank(&b, &case["expect"], &mut counts),
                }
            }
            "actor" => {
                counts.actor += 1;
                match anim::parse_actor(data, base) {
                    None => {
                        assert!(case["expect"].is_null(), "{what}: rust has no actor");
                        counts.actor_none += 1;
                    }
                    Some(bones) => {
                        let want = case["expect"].as_array().expect("bones");
                        assert_eq!(bones.len(), want.len(), "{what}: bone count");
                        for (b, w) in bones.iter().zip(want) {
                            check_bone(b, w, &mut counts);
                        }
                    }
                }
            }
            "skin" => {
                counts.skin += 1;
                match anim::parse_skin(data, base) {
                    None => {
                        assert!(case["expect"].is_null(), "{what}: rust has no skin");
                        counts.skin_none += 1;
                    }
                    Some(sk) => check_skin(&sk, &case["expect"]),
                }
            }
            "poses" => {
                counts.poses += 1;
                let rest: Option<Vec<[f64; 3]>> = case["rest"].as_array().map(|r| {
                    r.iter()
                        .map(|p| {
                            let p = p.as_array().expect("position");
                            [float(&p[0]), float(&p[1]), float(&p[2])]
                        })
                        .collect()
                });
                let mut hp = handpose::parse_poses(data, base, rest.as_deref()).expect("poses");
                let want = &case["expect"];
                assert_eq!(
                    hp.count as u64,
                    want["count"].as_u64().expect("count"),
                    "{what}: count"
                );
                assert_eq!(
                    hp.vertices as u64,
                    want["vertices"].as_u64().expect("vertices"),
                    "{what}: vertices"
                );
                let blocks = want["blocks"].as_array().expect("blocks");
                assert_eq!(hp.blocks.len(), blocks.len(), "{what}: pose count");
                for (k, (gb, wb)) in hp.blocks.iter().zip(blocks).enumerate() {
                    let wb = wb.as_array().expect("block");
                    assert_eq!(gb.len(), wb.len(), "{what}: pose {k} vertex count");
                    for (vi, (gv, wv)) in gb.iter().zip(wb).enumerate() {
                        same_opt(
                            Some(gv.as_slice()),
                            wv,
                            &format!("{what} pose {k} vertex {vi}"),
                            &mut counts,
                        );
                    }
                }
                let extents = want["extents"].as_array().expect("extents");
                for (k, (g, w)) in hp.extents.iter().zip(extents).enumerate() {
                    same(*g, w, &format!("{what} extent {k}"), &mut counts);
                }
                let axes = want["axes"].as_array().expect("axes");
                for (k, (g, w)) in hp.axes.iter().zip(axes).enumerate() {
                    same_opt(
                        Some(g.as_slice()),
                        w,
                        &format!("{what} axes {k}"),
                        &mut counts,
                    );
                }
                hp.groups = case["groups"].as_array().map(|gs| {
                    gs.iter()
                        .map(|g| {
                            g.as_array()
                                .expect("group")
                                .iter()
                                .map(|i| i.as_u64().expect("id") as usize)
                                .collect()
                        })
                        .collect()
                });
                match hp.bat_pose() {
                    Ok(v) => assert_eq!(
                        v.map(|k| k as u64),
                        want["bat_pose"].as_u64(),
                        "{what}: bat_pose"
                    ),
                    Err(_) => assert_eq!(
                        want["bat_pose"].as_str(),
                        Some("error"),
                        "{what}: bat_pose should fail"
                    ),
                }
                match hp.rest_pose() {
                    Ok(k) => assert_eq!(
                        Some(k as u64),
                        want["rest_pose"].as_u64(),
                        "{what}: rest_pose"
                    ),
                    Err(_) => assert_eq!(
                        want["rest_pose"].as_str(),
                        Some("error"),
                        "{what}: rest_pose should fail"
                    ),
                }
            }
            other => panic!("unknown case kind {other}"),
        }
    }
    eprintln!("anim/handpose vectors: {counts:?}");
}
