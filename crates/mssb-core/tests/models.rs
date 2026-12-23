//! Every model on the disc, written back three ways: as it was read, built again from its
//! triangles, and exported to glTF and imported.
//!
//! Skips unless `MSSB_GAME` names a disc (an image or a folder). Run it in release:
//! `MSSB_GAME=... cargo test --release -p mssb-core --test models`. With `-- --nocapture` it
//! also prints how many models came back the same.

use std::collections::BTreeMap;
use std::path::Path;

use mssb_core::collision;
use mssb_core::formats::{identify, FileInfo};
use mssb_core::game::Game;
use mssb_core::geo::{Object, Palette};
use mssb_core::glb::Scene;
use mssb_core::index::Entry;
use mssb_core::model_import::{import, refusal};
use mssb_core::morph::{is_morph, Morph, Target};
use mssb_core::park_collision;
use mssb_core::remodel::{replace, Rules};
use mssb_core::rigged::Rig;
use mssb_core::skin::{is_skin, Skin};
use mssb_core::store::models::ModelOpts;
use mssb_core::store::Store;
use mssb_core::surface::{build, surfaces, Look};

/// Leftovers that end before their model does.
const CUT_SHORT: &str = "unreferenced/proto/hitomi";

/// Models that the glTF export can't show whole, with what is missing.
const NOT_EXPORTED: [(&str, &str); 7] = [
    // the developers' tests of the drawing code, with settings that nothing else uses
    ("prop/skin_test/daisy_t00.dat", "UV map"),
    ("prop/skin_test/test05.dat", "UV map"),
    ("prop/skin_test/wario.dat", "its export is not like it"),
    // hands whose shading texture is in a file that isn't known
    ("hand/debug_viewer/wario.dat", "UV map"),
    ("hand/debug_viewer/waluigi.dat", "UV map"),
    ("unreferenced/char/wario/hand_", "UV map"),
    ("unreferenced/char/waluigi/hand_", "UV map"),
];

fn store() -> Option<Store> {
    let Ok(game) = std::env::var("MSSB_GAME") else {
        eprintln!("MSSB_GAME not set, skipping");
        return None;
    };
    let game = Game::detect(Some(Path::new(&game)), None);
    Some(Store::open(None, None, Some(game)).unwrap())
}

struct Model<'a> {
    entry: &'a Entry,
    section: usize,
    path: String,
    bytes: Vec<u8>,
    palette: Palette,
}

/// Calls `f` with every model on the disc.
fn each_model(st: &Store, mut f: impl FnMut(Model)) {
    let mut n = 0;
    for entry in &st.entries {
        let Ok(info) = st.info(entry) else { continue };
        for s in info.sections.iter().filter(|s| s.kind == "geopalette") {
            let data = st.data(entry).unwrap();
            let bytes = data[s.offset..s.offset + s.size].to_vec();
            let path = st.paths.get(&entry.id).cloned().unwrap_or_default();
            let palette = match Palette::read(&bytes) {
                Ok(p) => p,
                Err(_) if path.starts_with(CUT_SHORT) => continue,
                Err(e) => panic!("{path} section {}: {e:#}", s.index),
            };
            n += 1;
            f(Model {
                entry,
                section: s.index,
                path,
                bytes,
                palette,
            });
        }
        st.forget_memory(entry.id);
    }
    assert!(n > 1000, "only {n} models");
}

/// Where a model's texture records point to the textures' names.
fn name_pointers(model: &[u8]) -> Vec<usize> {
    let word = |at: usize| u32::from_be_bytes(model[at..at + 4].try_into().unwrap()) as usize;
    let mut out = Vec::new();
    for i in 0..word(0xC) {
        let base = word(0x14 + 8 * i);
        for t in 0..usize::from(model[base + 0x14]) {
            out.push(base + word(base + 8) + 16 * t + 8);
        }
    }
    out
}

/// Every model that can be replaced, put back into its file from its own export.
#[test]
fn a_file_takes_its_own_export() {
    let Some(st) = store() else { return };
    let mut done = 0;
    for e in &st.entries {
        let Ok(info) = st.info(e) else { continue };
        for s in info.sections.iter().filter(|s| s.kind == "geopalette") {
            if refusal(&st, e, s.index).is_some() {
                continue;
            }
            let at = format!("{} section {}", st.paths[&e.id], s.index);
            let opts = ModelOpts {
                rig: true,
                ..ModelOpts::default()
            };
            let glb = st.glb(e, s.index, &opts).unwrap();
            let new = import(&st, e, s.index, &glb).unwrap_or_else(|e| panic!("{at}: {e:#}"));
            assert!(new.notes.is_empty(), "{at}: {:?}", new.notes);
            assert_eq!(new.textures, 0, "{at}");
            let after = identify(&new.files[0].1).unwrap();
            let kinds = |f: &FileInfo| {
                let all = f.sections.iter();
                all.map(|s| (s.kind, s.textures.len())).collect::<Vec<_>>()
            };
            assert_eq!(kinds(&after), kinds(&info), "{at}");
            done += 1;
        }
        st.forget_memory(e.id);
    }
    println!("{done} models");
    assert!(done > 200, "only {done} models can be replaced");
}

#[test]
fn every_model_can_be_written_back() {
    let Some(st) = store() else { return };
    let (mut same, mut names, mut other) = (0, 0, Vec::new());
    each_model(&st, |m| {
        let out = m.palette.write().unwrap();
        let name = format!("{} section {}", m.path, m.section);
        assert_eq!(Palette::read(&out).unwrap(), m.palette, "{name}");
        if out == m.bytes {
            same += 1;
            return;
        }
        let mut masked = out.clone();
        if out.len() == m.bytes.len() {
            for at in name_pointers(&out) {
                masked[at..at + 4].copy_from_slice(&m.bytes[at..at + 4]);
            }
        }
        if masked == m.bytes {
            names += 1;
        } else {
            other.push(name);
        }
    });
    println!(
        "{same} models are the same to the byte, {names} but for where a texture's name is, \
         {} have other gaps between their parts: {other:#?}",
        other.len()
    );
    assert!(
        other.len() < 30,
        "{} models come out different",
        other.len()
    );
}

type Triangle = Vec<u32>;

/// The triangles of each surface, sorted, without those that have no area and without the
/// coordinates the game doesn't read.
fn triangles(o: &Object) -> Vec<(Look, Vec<Triangle>)> {
    // a model with whole floats has more digits than a trip through a skeleton keeps
    let floats = o.positions.format >> 4 == 4;
    let mut out = Vec::new();
    for s in surfaces(o).unwrap() {
        let sets = s.look.sets();
        let mut all = Vec::new();
        for t in &s.triangles {
            let p = t.map(|c| c.position);
            if p[0] == p[1] || p[1] == p[2] || p[2] == p[0] {
                continue;
            }
            let c = t.map(|c| {
                let mut v = match floats {
                    true => c.position.map(|v| (v * 1000.0).round() + 0.0).to_vec(),
                    false => c.position.to_vec(),
                };
                v.extend(c.normal.unwrap_or_default());
                v.extend(c.color.unwrap_or_default());
                v.extend(c.coords[..sets].iter().flat_map(|c| c.unwrap()));
                v.into_iter().map(f32::to_bits).collect::<Vec<_>>()
            });
            // begin with the lowest corner, whichever one the triangle was drawn from
            let first = (0..3).min_by_key(|&i| &c[i]).unwrap();
            all.push([0, 1, 2].map(|i| c[(first + i) % 3].clone()).concat());
        }
        all.sort();
        if !all.is_empty() {
            out.push((s.look, all));
        }
    }
    out
}

#[test]
fn every_model_can_be_built_from_its_triangles() {
    let Some(st) = store() else { return };
    let (mut before, mut after) = (0, 0);
    each_model(&st, |m| {
        let mut new = m.palette.clone();
        for o in &mut new.objects {
            let name = format!("{} section {} {}", m.path, m.section, o.name);
            let built = surfaces(o).and_then(|s| build(o, &s));
            let built = built.unwrap_or_else(|e| panic!("{name}: {e:#}"));
            assert!(triangles(o) == triangles(&built), "{name} is different");
            *o = built;
        }
        let out = new.write().unwrap();
        assert_eq!(Palette::read(&out).unwrap(), new, "{}", m.path);
        before += m.bytes.len();
        after += out.len();
    });
    println!("{before} bytes of models, {after} built again");
    assert!(after < before);
}

/// What the corners of a triangle have but for the normals, and the normals.
type Bare = (Vec<u32>, Vec<f32>);

/// An object's triangles by look, in the order the looks are first drawn. An export joins the
/// surfaces that look the same.
fn by_look(o: &Object) -> Vec<(Look, Vec<Bare>)> {
    let mut out: Vec<(Look, Vec<Bare>)> = Vec::new();
    for (look, triangles) in triangles(o) {
        let bare = triangles.iter().map(|t| {
            let corners = t.chunks(t.len() / 3);
            let but = |c: &[u32]| [&c[..3], &c[6..]].concat();
            let normals = |c: &[u32]| [c[3], c[4], c[5]].map(f32::from_bits);
            (
                corners.clone().flat_map(but).collect(),
                corners.flat_map(normals).collect(),
            )
        });
        match out.iter_mut().find(|l| l.0 == look) {
            Some(l) => l.1.extend(bare),
            None => out.push((look, bare.collect())),
        }
    }
    for (_, triangles) in &mut out {
        triangles.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.partial_cmp(&b.1).unwrap()));
    }
    out
}

#[test]
fn every_model_can_be_exported_and_imported() {
    let Some(st) = store() else { return };
    let opts = ModelOpts {
        rig: true,
        ..Default::default()
    };
    let (mut all, mut left_out, mut off) = (0, 0, 0.0f32);
    each_model(&st, |m| {
        let name = format!("{} section {}", m.path, m.section);
        let glb = st.glb(m.entry, m.section, &opts).unwrap();
        let scene = Scene::read(&glb).unwrap();
        let rig = Rig::default();
        let new = match replace(&m.palette, &rig, &scene, &scene, &Rules::strict()) {
            Ok(n) => {
                assert!(n.notes.is_empty(), "{name}: {:?}", n.notes);
                n.palette
            }
            Err(e) => {
                let e = format!("{e:#}");
                let known = NOT_EXPORTED
                    .iter()
                    .any(|(path, why)| m.path.starts_with(path) && e.contains(why));
                assert!(known, "{name}: {e}");
                left_out += 1;
                return;
            }
        };
        all += 1;
        for (a, b) in m.palette.objects.iter().zip(&new.objects) {
            let (a, b, name) = (by_look(a), by_look(b), format!("{name} {}", a.name));
            let looks = |all: &[(Look, Vec<Bare>)]| all.iter().map(|l| l.0.clone()).collect();
            let (old, new): (Vec<Look>, Vec<Look>) = (looks(&a), looks(&b));
            assert_eq!(old, new, "{name}");
            for ((look, a), (_, b)) in a.iter().zip(&b) {
                let same = a.iter().map(|t| &t.0).eq(b.iter().map(|t| &t.0));
                assert!(same, "{name}: other triangles with {look:x?}");
                let normals = |all: &[Bare]| all.iter().flat_map(|t| t.1.clone()).collect();
                let (a, b): (Vec<f32>, Vec<f32>) = (normals(a), normals(b));
                off = a.iter().zip(&b).fold(off, |m, (a, b)| m.max((a - b).abs()));
            }
        }
    });
    println!("{all} models came back, {left_out} did not; normals are off by {off} at most");
    // the export makes each normal one long, and they are stored in steps of up to 1/1024
    assert!(off < 0.0025, "a normal is off by {off}");
}

/// Every stadium's own collision, exported and imported.
#[test]
fn a_stadium_takes_its_own_collision() {
    let Some(st) = store() else { return };
    let mut n = 0;
    for e in &st.entries {
        if !park_collision::has(&st, e) {
            continue;
        }
        n += 1;
        let path = &st.paths[&e.id];
        let glb = park_collision::export(&st, e).unwrap();
        let made = park_collision::import(&st, e, &glb).unwrap();
        assert_eq!(made.notes, Vec::<String>::new(), "{path}");
        // the same area of each surface: cutting at the foul lines only makes more triangles
        let was = areas(&st.data(e).unwrap(), &st.info(e).unwrap());
        let now = areas(&made.data, &identify(&made.data).unwrap());
        assert_eq!(
            was.keys().collect::<Vec<_>>(),
            now.keys().collect::<Vec<_>>(),
            "{path}"
        );
        for (tag, a) in was {
            let b = now[&tag];
            assert!((a - b).abs() < 0.001 * a, "{path}: {a} and {b} of {tag}");
        }
    }
    assert_eq!(n, 13);
    // a minigame's arena in place of a park
    let id_of = |path: &str| {
        let id = st.paths.iter().find(|p| p.1 == path).unwrap().0;
        st.get(&id.to_string()).unwrap()
    };
    let arena = id_of("stadium/bowsers_castle_minigame.dat");
    let glb = park_collision::export(&st, arena).unwrap();
    let park = id_of("stadium/mario_stadium.dat");
    let made = park_collision::import(&st, park, &glb).unwrap();
    assert!(!made.notes.is_empty());
}

/// How large each kind of surface is in a stadium's collision.
fn areas(data: &[u8], info: &FileInfo) -> BTreeMap<u16, f64> {
    let s = info
        .sections
        .iter()
        .find(|s| collision::is_table(s.magic))
        .unwrap();
    let (triangles, tags, problems) =
        collision::triangles(&data[s.offset..s.offset + s.size]).unwrap();
    assert!(problems.is_empty(), "{problems:?}");
    let mut out = BTreeMap::new();
    for (t, tag) in triangles.iter().zip(tags) {
        let u = [t.1 .0 - t.0 .0, t.1 .1 - t.0 .1, t.1 .2 - t.0 .2];
        let v = [t.2 .0 - t.0 .0, t.2 .1 - t.0 .1, t.2 .2 - t.0 .2];
        let n = [
            u[1] * v[2] - u[2] * v[1],
            u[2] * v[0] - u[0] * v[2],
            u[0] * v[1] - u[1] * v[0],
        ];
        *out.entry(tag & 0x7F).or_default() += n.map(|v| v * v).iter().sum::<f64>().sqrt() / 2.0;
    }
    out
}

#[test]
fn every_skin_and_shape_can_be_written_back() {
    let Some(st) = store() else { return };
    let (mut skins, mut shapes) = (0, 0);
    for e in &st.entries {
        let Ok(info) = st.info(e) else { continue };
        let path = &st.paths[&e.id];
        for s in info.sections.iter().filter(|s| s.kind == "unknown") {
            let data = st.data(e).unwrap();
            let bytes = &data[s.offset..(s.offset + s.size).min(data.len())];
            if is_skin(&data, s.offset) {
                let out = Skin::read(bytes).unwrap().write().unwrap();
                // the last section of a few files has something else behind it
                assert!(out == bytes[..out.len()], "{path} section {}", s.index);
                skins += 1;
            }
            if is_morph(&data, s.offset) {
                let m = Morph::read(bytes).unwrap();
                let out = m.write().unwrap();
                // what it writes can come in another order
                let sorted = |mut m: Morph| {
                    m.moved.sort_by_key(|m| m.target);
                    m
                };
                let again = Morph::read(&out).unwrap();
                assert!(sorted(again) == sorted(m), "{path} section {}", s.index);
                shapes += 1;
            }
        }
        st.forget_memory(e.id);
    }
    println!("{skins} skins, {shapes} sets of shapes");
    assert!(
        skins > 150 && shapes > 400,
        "{skins} skins, {shapes} shapes"
    );
}

/// A corner without its motion, the weights of its bones, and its point's and texture
/// coordinates' shapes.
type Moving = (String, Vec<(u16, u16)>, Vec<i16>, Vec<i16>);

/// How each corner of an object moves, sorted.
fn moving(o: &Object, number: usize, rig: &Rig) -> Vec<Moving> {
    let weights = rig.skin.as_ref().map(Skin::weights).unwrap_or_default();
    let shapes = |target: Target, i: usize| {
        let all = rig.morph.iter().flat_map(|m| &m.moved);
        let own = all.filter(|m| m.target == target);
        own.flat_map(|m| m.values.get(&(i as u16)).cloned().unwrap_or_default())
            .collect::<Vec<i16>>()
    };
    let mut out = Vec::new();
    for s in surfaces(o).unwrap() {
        for t in &s.triangles {
            let p = t.map(|c| c.tags[0]);
            if p[0] == p[1] || p[1] == p[2] || p[2] == p[0] {
                continue;
            }
            for c in t {
                let mut bones = match o.interleaved {
                    true => weights[&c.tags[0]].clone(),
                    false => Vec::new(),
                };
                bones.sort_unstable();
                out.push((
                    format!("{:?} {:?} {:?}", c.position, c.coords[0], c.color),
                    bones,
                    shapes(Target::Points(number as u16), c.tags[0]),
                    shapes(Target::Coords(number as u16), c.tags[1]),
                ));
            }
        }
    }
    out.sort();
    out
}

/// Every model that moves by itself, put back from its own export: the same bones and shapes.
#[test]
fn characters_come_back_with_their_bones_and_faces() {
    let Some(st) = store() else { return };
    let (mut bodies, mut faces) = (0, 0);
    for e in &st.entries {
        let Ok(info) = st.info(e) else { continue };
        for s in info.sections.iter().filter(|s| s.kind == "geopalette") {
            let at = format!("{} section {}", st.paths[&e.id], s.index);
            let (Ok(skin), Ok(morph)) = (st.skin(e, s.index), st.morph(e, s.index)) else {
                continue;
            };
            if skin.is_none() && morph.is_none() || refusal(&st, e, s.index).is_some() {
                continue;
            }
            let glb = st.glb(e, s.index, &ModelOpts::default()).unwrap();
            let new = import(&st, e, s.index, &glb).unwrap();
            // a hand is in two files on the disc and one in ARAM
            if at.starts_with("char/mario/hand_") {
                assert_eq!(new.files.len(), 3, "{at}");
            }
            let data = &new.files[0].1;
            let after = identify(data).unwrap();
            let section = |n: Option<usize>| {
                let s = &after.sections[n?];
                Some(&data[s.offset..(s.offset + s.size).min(data.len())])
            };
            let skin_at = section(st.skin_section(e, s.index).unwrap());
            let morph_at = section(st.morph_section(e, s.index).unwrap());
            let made = Rig {
                skin: skin_at.map(|b| Skin::read(b).unwrap()),
                morph: morph_at.map(|b| Morph::read(b).unwrap()),
            };
            let was = st.data(e).unwrap();
            let was = Palette::read(&was[s.offset..s.offset + s.size]).unwrap();
            let is = Palette::read(section(Some(s.index)).unwrap()).unwrap();
            bodies += usize::from(skin.is_some());
            faces += usize::from(morph.is_some());
            let count = morph.as_ref().map_or(1, |m| m.shapes);
            let old = Rig { skin, morph };
            for (n, (a, b)) in was.objects.iter().zip(&is.objects).enumerate() {
                let scale = f32::from(1u16 << (a.positions.format & 0xF));
                let (a, b) = (moving(a, n, &old), moving(b, n, &made));
                assert_eq!(a.len(), b.len(), "{at} part {n}");
                // two of an original's points can differ in how they move and in nothing else
                let mut other = 0;
                for (a, b) in a.iter().zip(&b) {
                    assert_eq!(a.0, b.0, "{at} part {n}");
                    let near = a.1.len() == b.1.len()
                        && (a.1.iter().zip(&b.1))
                            .all(|(a, b)| a.0 == b.0 && a.1.abs_diff(b.1) <= 2);
                    // a glTF file has four bones for a point
                    let near = near || a.1.len() > 4 && b.1.len() == 4;
                    // The import drops what a shape adds to a normal when it is 0.003 or less.
                    let dropped = (0.003 * scale) as u16 + 2;
                    let shapes = |a: &[i16], b: &[i16], normals: bool| {
                        let width = a.len().max(b.len()) / count;
                        let close = |i: usize, a: i16, b: i16| {
                            let normal = normals && width == 6 && i % 6 >= 3;
                            a.abs_diff(b) <= if normal { dropped } else { 2 }
                        };
                        let all = |a: &[i16], b: &[i16]| {
                            (a.iter().zip(b).enumerate()).all(|(i, (a, b))| close(i, *a, *b))
                        };
                        // one that is the same in each shape doesn't move
                        let still = |v: &[i16]| v.chunks(width).all(|c| all(&v[..width], c));
                        match (a, b) {
                            ([], []) => true,
                            (v, []) | ([], v) => still(v),
                            _ => all(a, b),
                        }
                    };
                    let same = near && shapes(&a.2, &b.2, true) && shapes(&a.3, &b.3, false);
                    other += usize::from(!same);
                }
                assert!(
                    other == 0 || at.contains("toadsworth"),
                    "{at} part {n}: {other} of {} corners move in another way",
                    a.len()
                );
            }
        }
        st.forget_memory(e.id);
    }
    println!("{bodies} bodies, {faces} with shapes");
    assert!(
        bodies > 150 && faces > 400,
        "{bodies} bodies, {faces} with shapes"
    );
}
