//! Animations exported to glTF, changed and put back.
//!
//! Skips unless `MSSB_GAME` names a disc (an image or a folder). Run it in release:
//! `MSSB_GAME=... cargo test --release -p mssb-core --test anim_import`.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

use mssb_core::anim::{is_static, parse_bank, unique_names, Bank};
use mssb_core::anim_curve::{angle, ANGLE};
use mssb_core::anim_import::{about, animations_in, import, new_bank, Ask, Imported};
use mssb_core::game::Game;
use mssb_core::store::models::ModelOpts;
use mssb_core::store::Store;
use serde_json::Value;

fn store() -> Option<Store> {
    let Ok(game) = std::env::var("MSSB_GAME") else {
        eprintln!("MSSB_GAME not set, skipping");
        return None;
    };
    let game = Game::detect(Some(Path::new(&game)), None);
    let st = Store::open(None, None, Some(game)).unwrap();
    Some(st)
}

fn export(st: &Store, entry: &str, section: usize, bank: &str) -> Option<Vec<u8>> {
    let opts = ModelOpts {
        rig: true,
        bank_keys: vec![bank.to_string()],
        ..Default::default()
    };
    let glb = st.glb(st.get(entry).unwrap(), section, &opts).ok()?;
    Some(glb.to_vec())
}

/// An exported file that can be changed.
struct Glb {
    doc: Value,
    bin: Vec<u8>,
}

impl Glb {
    fn read(d: &[u8]) -> Glb {
        let size = |at: usize| u32::from_le_bytes(d[at..at + 4].try_into().unwrap()) as usize;
        let json = size(12);
        Glb {
            doc: serde_json::from_slice(&d[20..20 + json]).unwrap(),
            bin: d[28 + json..].to_vec(),
        }
    }

    fn write(&self) -> Vec<u8> {
        let mut json = serde_json::to_vec(&self.doc).unwrap();
        json.resize(json.len().next_multiple_of(4), b' ');
        let mut out = b"glTF".to_vec();
        let all = 28 + json.len() + self.bin.len();
        for (n, kind, data) in [
            (json.len(), b"JSON", &json),
            (self.bin.len(), b"BIN\0", &self.bin),
        ] {
            if out.len() == 4 {
                out.extend(2u32.to_le_bytes());
                out.extend((all as u32).to_le_bytes());
            }
            out.extend((n as u32).to_le_bytes());
            out.extend(kind);
            out.extend(data);
        }
        out
    }

    fn animation(&self, name: &str) -> &Value {
        let all = self.doc["animations"].as_array().unwrap();
        all.iter().find(|a| a["name"] == name).unwrap()
    }

    /// Changes the numbers of an accessor, `n` at a time.
    fn change(&mut self, accessor: &Value, n: usize, f: impl Fn(&mut [f32])) {
        let a = &self.doc["accessors"][accessor.as_u64().unwrap() as usize];
        let view = &self.doc["bufferViews"][a["bufferView"].as_u64().unwrap() as usize];
        let of = |v: &Value| v.as_u64().unwrap_or(0) as usize;
        let at = of(&view["byteOffset"]) + of(&a["byteOffset"]);
        for item in self.bin[at..at + of(&a["count"]) * n * 4].chunks_exact_mut(n * 4) {
            let (parts, _) = item.as_chunks_mut::<4>();
            let mut v: Vec<f32> = parts.iter().map(|b| f32::from_le_bytes(*b)).collect();
            f(&mut v);
            for (b, x) in parts.iter_mut().zip(v) {
                *b = x.to_le_bytes();
            }
        }
    }

    /// Stretches an animation.
    fn stretch(&mut self, name: &str, by: f32) {
        let samplers = self.animation(name)["samplers"].clone();
        let samplers = samplers.as_array().unwrap();
        let inputs: BTreeSet<u64> = samplers
            .iter()
            .filter_map(|s| s["input"].as_u64())
            .collect();
        for i in inputs {
            self.change(&Value::from(i), 1, |t| t[0] *= by);
        }
    }

    /// Turns a bone by `more` radians about its own z axis, all through an animation.
    fn turn(&mut self, name: &str, bone: &str, more: f32) {
        let anim = self.animation(name).clone();
        let nodes = self.doc["nodes"].as_array().unwrap();
        let node = nodes.iter().position(|n| n["name"] == bone).unwrap();
        let channels = anim["channels"].as_array().unwrap();
        let channel = channels
            .iter()
            .find(|c| c["target"]["node"] == node && c["target"]["path"] == "rotation");
        let sampler = channel.unwrap()["sampler"].as_u64().unwrap() as usize;
        let (s, c) = (more / 2.0).sin_cos();
        self.change(&anim["samplers"][sampler]["output"], 4, |q| {
            let [x, y, z, w] = [q[0], q[1], q[2], q[3]];
            q.copy_from_slice(&[c * x + s * y, c * y - s * x, c * z + s * w, c * w - s * z]);
        });
    }
}

const SWING: &str = "animations 1 / b00_wa_000";

fn put(st: &Store, glb: &[u8], name: &str, other_length: bool) -> Result<Imported, String> {
    let ask = Ask {
        model: 2,
        bank: "93:0",
        name,
        other_length,
    };
    import(st, st.get("91").unwrap(), &ask, glb).map_err(|e| format!("{e:#}"))
}

fn mario() -> Option<(Store, Glb, Bank)> {
    let st = store()?;
    let glb = Glb::read(&export(&st, "91", 2, "93:0")?);
    let bank = st.bank("93:0").unwrap().unwrap().1.clone();
    Some((st, glb, bank))
}

#[test]
fn every_animation_comes_back_as_it_was() {
    let Some(st) = store() else { return };
    let mut jobs = Vec::new();
    let mut seen = BTreeSet::new();
    for e in &st.entries {
        for m in st.models(e).unwrap_or_default() {
            for b in st.banks(e).unwrap_or_default() {
                let own = b.model.flatten().is_none_or(|s| s == m.section);
                // models with as many bones have the same ones
                let bones = st.actor_for(e, m.section).unwrap().map_or(0, |b| b.len());
                if own && bones > 0 && seen.insert((b.key.clone(), bones)) {
                    jobs.push((e.id.to_string(), m.section, b.key));
                }
            }
        }
    }
    let (next, done) = (AtomicUsize::new(0), AtomicUsize::new(0));
    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| {
                while let Some((id, section, key)) = jobs.get(next.fetch_add(1, Ordering::Relaxed))
                {
                    if about(&st, key).unwrap().why.is_some() {
                        continue;
                    }
                    let Some(glb) = export(&st, id, *section, key) else {
                        continue;
                    };
                    let (label, bank) = &st.bank(key).unwrap().unwrap();
                    let names = unique_names(&bank.sequences);
                    for (_, name) in bank.sequences.iter().zip(names).filter(|s| !is_static(s.0)) {
                        let name = match label.as_str() {
                            "" => name,
                            l => format!("{l} / {name}"),
                        };
                        let ask = Ask {
                            model: *section,
                            bank: key,
                            name: &name,
                            other_length: false,
                        };
                        let r = import(&st, st.get(id).unwrap(), &ask, &glb);
                        let why = r.map(|m| m.bones).unwrap_err().to_string();
                        if why.contains("just as it does now") {
                            done.fetch_add(1, Ordering::Relaxed);
                        } else {
                            assert!(
                                why.contains("none of this model's bones"),
                                "{key} {name}: {why}"
                            );
                        }
                    }
                }
            });
        }
    });
    let done = done.into_inner();
    println!("{done} animations came back");
    assert!(done > 5000, "{done}");
}

#[test]
fn one_bone_is_changed_and_the_rest_stays() {
    let Some((st, mut glb, before)) = mario() else {
        return;
    };
    glb.turn(SWING, "bone16", 0.5);
    let made = put(&st, &glb.write(), SWING, false).unwrap();
    assert_eq!((made.id, made.bones, made.length), (93, 1, 60.0));
    assert!(made.notes.is_empty(), "{:?}", made.notes);

    let after = parse_bank(&made.data, 0).unwrap();
    // the names aren't in the file
    for (a, b) in after.sequences.iter().zip(&before.sequences).skip(1) {
        assert!(a.tracks == b.tracks, "{}", b.name);
    }
    let (old, new) = (&before.sequences[0].tracks, &after.sequences[0].tracks);
    assert_eq!(old.len(), new.len());
    for (a, b) in old.iter().zip(new) {
        if a.bone != 16 {
            assert!(a == b, "bone {}", a.bone);
            continue;
        }
        assert!(b.keys.len() <= 61);
        for f in 0..=60 {
            let q = |t: &mssb_core::anim::Track| t.at(f as f64).unwrap().quat.unwrap();
            assert!((angle(q(a), q(b)) - 0.5).abs() < 3.0 * ANGLE, "frame {f}");
        }
    }
}

#[test]
fn other_frame_rates_and_lengths_are_refused() {
    let Some((st, mut glb, _)) = mario() else {
        return;
    };
    glb.stretch(SWING, 1.25);
    let why = put(&st, &glb.write(), SWING, true).unwrap_err();
    assert!(why.contains("24 frames a second"), "{why}");
    glb.stretch(SWING, 1.6); // twice as long
    let why = put(&st, &glb.write(), SWING, false).unwrap_err();
    assert!(why.contains("120 frames long"), "{why}");
    let made = put(&st, &glb.write(), SWING, true).unwrap();
    assert_eq!(made.length, 120.0);
    let bank = parse_bank(&made.data, 0).unwrap();
    assert_eq!(bank.sequences[0].duration(), 120.0);
}

#[test]
fn another_skeleton_or_name_is_refused() {
    let Some((st, mut glb, _)) = mario() else {
        return;
    };
    let why = put(&st, &glb.write(), "animations 1 / nothing", false).unwrap_err();
    assert!(why.contains("no animation called"), "{why}");
    // Blender numbers a second animation with the same name
    glb.turn(SWING, "bone16", 0.5);
    let mut other = Glb {
        doc: glb.doc.clone(),
        bin: glb.bin.clone(),
    };
    for a in other.doc["animations"].as_array_mut().unwrap() {
        if a["name"] == SWING {
            a["name"] = format!("{SWING}.001").into();
        }
    }
    assert_eq!(put(&st, &other.write(), SWING, false).unwrap().bones, 1);
    for n in glb.doc["nodes"].as_array_mut().unwrap() {
        if n["name"] == "bone16" {
            n["name"] = "arm".into();
        }
    }
    let why = put(&st, &glb.write(), SWING, false).unwrap_err();
    assert!(why.contains("bone16"), "{why}");
}

/// A mod's own animation, as a file with nothing of the game's in it.
#[test]
fn an_animation_can_be_a_file_of_its_own() {
    let Some((st, mut glb, before)) = mario() else {
        return;
    };
    let new = |glb: &Glb, name: &str| {
        let ask = Ask {
            model: 2,
            bank: "93:0",
            name,
            other_length: true,
        };
        new_bank(&st, st.get("91").unwrap(), &ask, &glb.write()).map_err(|e| format!("{e:#}"))
    };
    let why = new(&glb, SWING).unwrap_err();
    assert!(why.contains("the game's own animation"), "{why}");

    glb.turn(SWING, "bone16", 0.5);
    let all = animations_in(&glb.write()).unwrap();
    let swing = all.iter().find(|a| a.0 == SWING).unwrap();
    assert!((swing.1 - 60.0).abs() < 0.01);
    let made = new(&glb, SWING).unwrap();
    assert_eq!(
        mssb_core::formats::identify(&made.data).unwrap().kind,
        "anim"
    );
    let bank = parse_bank(&made.data, 0).unwrap();
    assert_eq!(bank.sequences.len(), 1);
    assert_eq!(bank.sequences[0].name, "b00_wa_000");
    // every bone has keys, and poses it as the file does
    let new = &bank.sequences[0].tracks;
    for old in &before.sequences[0].tracks {
        let t = new.iter().find(|t| t.bone == old.bone).unwrap();
        let turned = if old.bone == 16 { 0.5 } else { 0.0 };
        for f in 0..=60 {
            let (a, b) = (old.at(f as f64).unwrap(), t.at(f as f64).unwrap());
            if let (Some(a), Some(b)) = (a.quat, b.quat) {
                let off = (angle(a, b) - turned).abs();
                assert!(off < 3.0 * ANGLE, "bone {} frame {f}: {off}", old.bone);
            }
            if let (Some(a), Some(b)) = (a.trans, b.trans) {
                let off = (0..3).map(|i| (a[i] - b[i]).abs()).fold(0.0, f64::max);
                assert!(off < 0.02, "bone {} frame {f}: {off}", old.bone);
            }
        }
    }
}

#[test]
fn a_file_says_what_it_is_for() {
    let Some(st) = store() else { return };
    let mario = about(&st, "93:0").unwrap();
    assert_eq!(mario.why, None);
    assert!(mario.characters.contains(&"Mario"), "{mario:?}");
    assert!(mario.used.contains(&"batting"), "{mario:?}");
    assert!(mario.waits.is_some());
    // the largest fielding file, which a match has nine times
    let wario = about(&st, "285:0").unwrap();
    let most = wario.largest.unwrap();
    assert!(
        most > wario.size && most < wario.size + 200_000,
        "{wario:?}"
    );
    // one that the scan once took for two files. The number of the second stays unused.
    let why = about(&st, "748:0").unwrap().why.unwrap();
    assert!(!why.contains("only part of it"), "{why}");
    assert!(st.by_id(749).is_none() && st.by_id(750).is_some());
}
