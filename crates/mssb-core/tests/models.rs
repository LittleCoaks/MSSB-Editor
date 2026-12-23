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
use mssb_core::park_collision;
use mssb_core::remodel::{replace, Rules};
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
            let after = identify(&new.data).unwrap();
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
        let new = match replace(&m.palette, &scene, &scene, &Rules::strict()) {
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
