//! The reference check: every entry of a disc, hashed the way
//! tools/reference.py hashed the Python backend's output, must match
//! `tests/reference/GYQE01.json`.
//!
//! Skips unless `MSSB_GAME` names the retail US disc (an image or a folder).
//! Run it in release: `MSSB_GAME=... cargo test --release -p mssb-core --test reference`.

use std::fs;
use std::path::Path;

use mssb_core::anim_curve::Mode;
use mssb_core::game::Game;
use mssb_core::index::Entry;
use mssb_core::store::Store;
use mssb_core::{anim, c3, text};
use serde_json::{json, Map, Value};
use sha1::{Digest, Sha1};

/// The first 16 hex digits of a SHA-1 (reference.py's `h`).
fn h(b: &[u8]) -> String {
    Sha1::digest(b)
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect::<String>()[..16]
        .to_string()
}

/// reference.py's `_pack`: tagged, little-endian, floats as f32 bits.
#[derive(Default)]
struct Pack(Vec<u8>);

impl Pack {
    fn none(&mut self) {
        self.0.push(b'N');
    }
    fn bool(&mut self, v: bool) {
        self.0.push(if v { b'T' } else { b'F' });
    }
    fn int(&mut self, v: i64) {
        self.0.push(b'I');
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn opt_int(&mut self, v: Option<i64>) {
        match v {
            Some(v) => self.int(v),
            None => self.none(),
        }
    }
    fn float(&mut self, v: f64) {
        self.0.push(b'f');
        self.0.extend_from_slice(&(v as f32).to_le_bytes());
    }
    fn str(&mut self, s: &str) {
        self.0.push(b'S');
        self.0.extend_from_slice(&(s.len() as u32).to_le_bytes());
        self.0.extend_from_slice(s.as_bytes());
    }
    fn list(&mut self, n: usize) {
        self.0.push(b'L');
        self.0.extend_from_slice(&(n as u32).to_le_bytes());
    }
    fn floats(&mut self, v: &[f64]) {
        self.list(v.len());
        for &x in v {
            self.float(x);
        }
    }
    fn opt_floats(&mut self, v: Option<&[f64]>) {
        match v {
            Some(v) => self.floats(v),
            None => self.none(),
        }
    }
    fn hash(&self) -> String {
        h(&self.0)
    }
}

/// `_model(m)`: [name, positions, normals, uvs, colours, draws] per mesh.
fn model_hash(m: &c3::Model) -> String {
    let mut p = Pack::default();
    p.list(m.meshes.len());
    for mm in &m.meshes {
        p.list(6);
        p.str(&mm.name);
        for set in [&mm.positions, &mm.normals] {
            p.list(set.len());
            for q in set.iter() {
                p.floats(q);
            }
        }
        p.list(mm.uvs.len());
        for q in &mm.uvs {
            p.floats(q);
        }
        p.list(mm.colors.len());
        for q in &mm.colors {
            p.floats(q);
        }
        p.list(mm.draws.len());
        for d in &mm.draws {
            p.list(5);
            p.opt_int(d.texture.map(|t| t as i64));
            p.int(i64::from(d.wrap));
            p.opt_int(d.picture.as_ref().map(|x| x.texture as i64));
            if d.tev == 0 {
                p.none();
            } else {
                p.list(2);
                p.int(i64::from(d.tev >> 16));
                p.int(i64::from(d.tev & 0xFFFF));
            }
            p.list(d.tris.len());
            for tri in &d.tris {
                p.list(3);
                for v in tri {
                    p.list(4);
                    p.opt_int(v.0.map(|x| x as i64));
                    p.opt_int(v.1.map(|x| x as i64));
                    p.opt_int(v.2.map(|x| x as i64));
                    p.opt_int(v.3.map(|x| x as i64));
                }
            }
        }
    }
    // not in the Python hashes: how a masked draw places its picture
    for mm in m
        .meshes
        .iter()
        .filter(|mm| mm.draws.iter().any(|d| d.picture.is_some()))
    {
        p.list(mm.uvs1.len());
        for q in &mm.uvs1 {
            p.floats(q);
        }
        for x in mm.draws.iter().filter_map(|d| d.picture.as_ref()) {
            p.int(i64::from(x.wrap));
            for v in x.uvs.iter().flatten() {
                p.opt_int(v.map(|x| x as i64));
            }
        }
    }
    // nor how a draw lays another texture over its own
    for mm in m
        .meshes
        .iter()
        .filter(|mm| mm.draws.iter().any(|d| d.overlay.is_some()))
    {
        for q in mm.uvs1.iter().chain(&mm.uvs2) {
            p.floats(q);
        }
        for o in mm.draws.iter().filter_map(|d| d.overlay.as_ref()) {
            p.str(o.blend.name());
            for l in std::iter::once(&o.picture).chain(&o.mask) {
                p.int(l.texture as i64);
                p.int(i64::from(l.wrap));
                p.int(l.set as i64);
                for v in l.uvs.iter().flatten() {
                    p.opt_int(v.map(|x| x as i64));
                }
            }
        }
    }
    p.hash()
}

/// `_bones(bones)`: [offset, id, parent, geo, inherit, scale, quat, trans].
fn bones_hash(bones: &[c3::Bone]) -> String {
    let mut p = Pack::default();
    p.list(bones.len());
    for b in bones {
        p.list(8);
        p.int(i64::from(b.offset));
        p.int(i64::from(b.id));
        p.int(i64::from(b.parent));
        p.opt_int(b.geo.map(i64::from));
        p.bool(b.inherit);
        p.floats(&b.scale);
        p.floats(&b.quat);
        p.floats(&b.trans);
    }
    p.hash()
}

/// `_bank(b)`: [skipped, [[name, [[bone, duration, quat_step, trans_step, keys]]]]].
fn bank_hash(b: &anim::Bank) -> String {
    let mut p = Pack::default();
    p.list(2);
    p.int(b.skipped as i64);
    p.list(b.sequences.len());
    for s in &b.sequences {
        p.list(2);
        p.str(&s.name);
        p.list(s.tracks.len());
        for t in &s.tracks {
            p.list(5);
            p.int(i64::from(t.bone));
            p.float(t.duration);
            p.bool(t.quat_mode == Mode::Hold);
            p.bool(t.trans_mode == Mode::Hold && t.scale_mode == Mode::Hold);
            p.list(t.keys.len());
            for k in &t.keys {
                p.list(4);
                p.float(k.time);
                p.opt_floats(k.quat.as_ref().map(|a| a.as_slice()));
                p.opt_floats(k.trans.as_ref().map(|a| a.as_slice()));
                p.opt_floats(k.scale.as_ref().map(|a| a.as_slice()));
            }
        }
    }
    p.hash()
}

/// `[[plain(c), c] for c in codes_of(data)]`, hashed.
fn text_hash(data: &[u8]) -> String {
    let codes = text::codes_of(data).unwrap_or_default();
    let mut p = Pack::default();
    p.list(codes.len());
    for c in &codes {
        p.list(2);
        p.str(&text::plain(c, text::Script::Latin));
        p.list(c.len());
        for &x in c.iter() {
            p.int(i64::from(x));
        }
    }
    p.hash()
}

/// reference.py's `entry_record`.
fn entry_record(st: &Store, e: &Entry) -> Map<String, Value> {
    let mut rec = Map::new();
    rec.insert("kind".into(), json!(e.kind));
    rec.insert("ntex".into(), json!(e.ntex));
    rec.insert("nsec".into(), json!(e.nsec));
    rec.insert("naud".into(), json!(e.naud));
    rec.insert("label".into(), json!(e.label));
    rec.insert("names".into(), json!(e.names));
    rec.insert("category".into(), json!(e.category));
    rec.insert(
        "path".into(),
        json!(st.paths.get(&e.id).cloned().unwrap_or_default()),
    );
    let data = match st.data(e) {
        Ok(d) => d,
        Err(_) => {
            rec.insert("error".into(), json!("data"));
            return rec;
        }
    };
    rec.insert("file".into(), json!(h(&data)));
    rec.insert("size".into(), json!(data.len()));
    let fi = match st.info(e) {
        Ok(f) => f,
        Err(_) => {
            rec.insert("error".into(), json!("info"));
            return rec;
        }
    };
    if !fi.sections.is_empty() {
        let s: Vec<Value> = fi
            .sections
            .iter()
            .map(|s| json!([s.index, s.kind, s.offset, s.size]))
            .collect();
        rec.insert("sections".into(), json!(s));
    }
    let texs = fi.all_textures();
    if !texs.is_empty() {
        let out: Vec<Value> = texs
            .iter()
            .map(|(_, t)| match t.decode_rgba(&data) {
                Ok(px) => json!([t.fmt, t.width, t.height, h(&px)]),
                Err(_) => json!([t.fmt, t.width, t.height, "error"]),
            })
            .collect();
        rec.insert("textures".into(), json!(out));
    }
    let mut bases: Vec<(Option<usize>, usize)> = vec![(None, 0)];
    bases.extend(fi.sections.iter().map(|s| (Some(s.index), s.offset)));
    let (mut models, mut actors, mut banks) = (Map::new(), Map::new(), Map::new());
    for (idx, base) in bases {
        let key = idx.map_or("file".to_string(), |i| i.to_string());
        if let Some(i) = idx {
            if fi.sections[i].kind == "geopalette" {
                match c3::parse_geopalette(&data, base) {
                    Ok(Some(m)) if m.triangle_count() > 0 => {
                        models.insert(key.clone(), json!(model_hash(&m)));
                    }
                    Ok(_) => {}
                    Err(_) => {
                        models.insert(key.clone(), json!("error"));
                    }
                }
            }
        }
        if c3::is_actor(&data, base) {
            if let Some(a) = c3::parse_actor(&data, base) {
                actors.insert(key.clone(), json!(bones_hash(&a)));
            }
        }
        if anim::is_bank(&data, base) {
            if let Some(b) = anim::parse_bank(&data, base) {
                banks.insert(key.clone(), json!(bank_hash(&b)));
            }
        }
    }
    for (k, m) in [("models", models), ("actors", actors), ("banks", banks)] {
        if !m.is_empty() {
            rec.insert(k.into(), Value::Object(m));
        }
    }
    if !fi.audio.is_empty() {
        let out: Vec<Value> = (0..fi.audio.len())
            .map(|n| match st.wav(e, n, None) {
                Ok(w) => json!(h(w.get(44..).unwrap_or(&[]))),
                Err(_) => json!("error"),
            })
            .collect();
        rec.insert("audio".into(), json!(out));
    }
    if fi.text.is_some() {
        rec.insert("text".into(), json!(text_hash(&data)));
    }
    rec
}

/// Animation files that the Python took for two files each. The second one had the next number.
const JOINED: [u64; 9] = [748, 970, 1051, 1061, 1110, 1132, 1239, 1294, 1434];

#[test]
fn every_entry_matches_the_reference() {
    let Ok(game) = std::env::var("MSSB_GAME") else {
        eprintln!("MSSB_GAME not set, skipping");
        return;
    };
    let want: Value = serde_json::from_str(
        &fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/reference/GYQE01.json"),
        )
        .expect("reference file"),
    )
    .expect("reference JSON");
    let want = want["entries"].as_object().expect("entries");
    let st =
        Store::open(None, None, Some(Game::detect(Some(Path::new(&game)), None))).expect("store");
    assert_eq!(st.entries.len() + JOINED.len(), want.len(), "entry count");

    let mut bad: Vec<String> = Vec::new();
    let mut fields = 0usize;
    for e in st.entries.iter().filter(|e| !JOINED.contains(&e.id)) {
        let got = entry_record(&st, e);
        let Some(w) = want.get(&e.id.to_string()).and_then(Value::as_object) else {
            bad.push(format!("entry {}: not in the reference", e.id));
            continue;
        };
        for (k, v) in &got {
            fields += 1;
            if w.get(k) != Some(v) {
                bad.push(format!(
                    "entry {} {k}: got {} want {}",
                    e.id,
                    short(v),
                    w.get(k).map_or("nothing".into(), short)
                ));
            }
        }
        for k in w.keys() {
            if !got.contains_key(k) {
                bad.push(format!("entry {} {k}: missing", e.id));
            }
        }
        st.forget_memory(e.id);
    }
    eprintln!(
        "{} entries, {fields} fields compared, {} differ",
        st.entries.len(),
        bad.len()
    );
    for b in bad.iter().take(40) {
        eprintln!("  {b}");
    }
    assert!(
        bad.is_empty(),
        "{} fields differ from the reference",
        bad.len()
    );
}

fn short(v: &Value) -> String {
    let s = v.to_string();
    if s.len() > 70 {
        format!("{}...", &s[..70])
    } else {
        s
    }
}
