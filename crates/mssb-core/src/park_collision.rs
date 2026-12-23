//! A stadium's collision from a glTF file: what the ball and the players meet.
//!
//! The name of a material says what kind of surface it is. The import also looks for the mistakes
//! that show only in a match, by the rules in the game's code:
//!
//! - A fielder in fair ground and less than 70 units from home isn't stopped by walls
//!   (`fielder.c`), and runners never are. The ball always is, except for a throw's first 20
//!   frames (`ballCollisionLogic`).
//! - The bases and the places where fielders start are fixed (`gameplay_tables.c`).
//! - A fly ball is a home run when it lands on a structure in fair ground.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use anyhow::{bail, ensure, Context, Result};
use serde_json::json;

use crate::collision::{self, is_table, FOUL};
use crate::formats::Section;
use crate::glb::Scene;
use crate::index::Entry;
use crate::park_size::is_stadium;
use crate::rebase::rebuild_container;
use crate::store::Store;

const GRASS: u16 = 1;
const WALL: u16 = 2;
const STRUCTURE: u16 = 3;
const FOUL_POLE: u16 = 4;
const UNCLIMBABLE_WALL: u16 = 5;
const DIRT: u16 = 6;
const PIT_WALL: u16 = 7;
const PIT: u16 = 8;
const ROUGH: u16 = 9;
const WATER: u16 = 10;
const CHOMP: u16 = 11;
/// surfaces that someone stands on, which only work from above
const GROUND: [u16; 5] = [GRASS, DIRT, PIT, ROUGH, WATER];

/// The words in a material's name, and the surface they stand for. None leaves the part out.
const WORDS: [(&[&str], Option<u16>); 15] = [
    (&["no", "collision"], None),
    (&["unclimbable", "wall"], Some(UNCLIMBABLE_WALL)),
    (&["pit", "wall"], Some(PIT_WALL)),
    (&["foul", "pole"], Some(FOUL_POLE)),
    (&["foul", "line"], Some(FOUL_POLE)),
    (&["rough", "terrain"], Some(ROUGH)),
    (&["chain", "chomp", "hazard"], Some(CHOMP)),
    (&["grass"], Some(GRASS)),
    (&["dirt"], Some(DIRT)),
    (&["wall"], Some(WALL)),
    (&["structure"], Some(STRUCTURE)),
    (&["rough"], Some(ROUGH)),
    (&["water"], Some(WATER)),
    (&["pit"], Some(PIT)),
    (&["nothing"], None),
];

/// The names to use, for the messages.
const NAMES: &str = "grass, dirt, rough, water, wall, unclimbable wall, structure, foul pole, \
                     pit or pit wall";

/// Fielders pass through walls that are nearer than this to home, in fair ground.
const SOLID_FROM: f64 = 70.0;
/// Where the game looks for foul ground: this far outside the lines.
const LINE: f64 = 0.15;
/// How far from home a match reaches.
const FAR: f64 = 200.0;

/// Places that are always the same: the name, x and z.
const PLACES: [(&str, f64, f64); 12] = [
    ("home plate", 0.05, 0.25),
    ("first base", 18.95, 19.4),
    ("second base", 0.1, 39.0),
    ("third base", -18.95, 19.4),
    ("the pitcher", 0.0, 18.4),
    ("the first baseman", 18.5, 22.0),
    ("the second baseman", 11.0, 36.0),
    ("the third baseman", -18.5, 22.0),
    ("the shortstop", -11.0, 36.0),
    ("the left fielder", -34.0, 60.0),
    ("the center fielder", 0.0, 76.0),
    ("the right fielder", 34.0, 60.0),
];

type P3 = [f64; 3];

/// Triangles in the game's space, where y points down. The front is where the corners run
/// counterclockwise, and only the front is solid.
#[derive(Default)]
struct Park {
    triangles: Vec<([P3; 3], u16)>,
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// Which way a triangle faces, or None for one without a surface.
fn facing(t: &[P3; 3]) -> Option<P3> {
    let n = cross(sub(t[1], t[0]), sub(t[2], t[0]));
    let size = dot(n, n).sqrt();
    (size > 1e-9).then(|| n.map(|v| v / size))
}

impl Park {
    /// The surface that a path meets first, and where, as the game's `checkCollision` does it.
    fn hit(&self, from: P3, to: P3) -> Option<(P3, u16)> {
        let way = sub(to, from);
        let mut best: Option<(f64, u16)> = None;
        for (t, tag) in &self.triangles {
            let (e1, e2) = (sub(t[1], t[0]), sub(t[2], t[0]));
            let n = cross(e1, e2);
            let d = -dot(way, n);
            if d <= 0.0 {
                continue; // from behind, or along it
            }
            let at = sub(from, t[0]);
            let k = dot(at, n) / d;
            if !(0.0..=best.map_or(1.0, |b| b.0)).contains(&k) {
                continue;
            }
            let q = cross(at, way);
            // the point's place between the corners, with a little room at the sides
            let (u, v) = (dot(e2, q) / d, -dot(e1, q) / d);
            if u >= -1e-6 && v >= -1e-6 && u + v <= 1.0 + 1e-6 {
                best = Some((k, *tag));
            }
        }
        best.map(|(k, tag)| {
            let p = [0, 1, 2].map(|i| from[i] + way[i] * k);
            (p, tag & !FOUL)
        })
    }

    fn below(&self, x: f64, z: f64, from: f64, to: f64) -> Option<(P3, u16)> {
        self.hit([x, -from, z], [x, -to, z])
    }

    /// What would go wrong in a match.
    fn warnings(&self) -> Vec<String> {
        let mut out = Vec::new();

        let mut near = f64::INFINITY;
        for (t, tag) in &self.triangles {
            let stops = matches!(*tag, WALL | STRUCTURE | UNCLIMBABLE_WALL | PIT_WALL | CHOMP);
            let steep = facing(t).is_some_and(|n| n[1].abs() < 0.7);
            let top = t.iter().map(|p| -p[1]).fold(f64::NEG_INFINITY, f64::max);
            let bottom = t.iter().map(|p| -p[1]).fold(f64::INFINITY, f64::min);
            if stops && steep && top > 0.5 && bottom < 1.0 {
                for i in 0..3 {
                    near = near.min(from_home(t[i], t[(i + 1) % 3]));
                }
            }
        }
        // a fielder's body reaches a little further
        if near < SOLID_FROM + 2.0 {
            out.push(format!(
                "A wall in fair ground is {near:.0} units from home. The game lets fielders walk \
                 through walls there that are less than {SOLID_FROM:.0} units away, and runners \
                 through any wall. Balls still bounce off"
            ));
        }

        let without: Vec<&str> = PLACES
            .iter()
            .filter(|(_, x, z)| self.below(*x, *z, 1.0, -1.0).is_none())
            .map(|p| p.0)
            .collect();
        if !without.is_empty() {
            out.push(format!(
                "There is no ground at height 0 for {}",
                without.join(", ")
            ));
        }

        let behind: Vec<&str> = PLACES
            .iter()
            .filter(|(_, x, z)| {
                let far = x.hypot(*z);
                let more = (far + 4.0) / far;
                far > 1.0
                    && self
                        .hit([0.0, -0.5, 0.0], [x * more, -0.5, z * more])
                        .is_some()
            })
            .map(|p| p.0)
            .collect();
        if !behind.is_empty() {
            out.push(format!(
                "A wall is between home and {}, or closer than 4 units behind",
                behind.join(", ")
            ));
        }

        let (mut open, mut no_stand) = (0, 0);
        let mut holes = Vec::new();
        let ways = 31;
        for i in 0..ways {
            // from just inside one line to just inside the other
            let a = (46.0 + 88.0 * f64::from(i) / f64::from(ways - 1)).to_radians();
            let (x, z) = (a.cos(), a.sin());
            let wall = self
                .hit([0.0, -0.5, 0.0], [FAR * x, -0.5, FAR * z])
                .map(|(p, _)| p[0].hypot(p[2]));
            open += i32::from(wall.is_none());
            let mut d = 2.0;
            while d < wall.unwrap_or(80.0) - 1.0 {
                if self.below(x * d, z * d, 0.5, -10.0).is_none() {
                    holes.push((x * d, z * d));
                }
                d += 3.0;
            }
            if let Some(wall) = wall {
                // a wall in the field is not the last one
                let mut last = wall;
                while let Some((p, _)) = self.hit(
                    [(last + 0.1) * x, -0.5, (last + 0.1) * z],
                    [FAR * x, -0.5, FAR * z],
                ) {
                    last = p[0].hypot(p[2]);
                }
                let mut d = wall;
                let mut stand = false;
                while !stand && d < last + 40.0 {
                    d += 2.0;
                    let hit = self.below(x * d, z * d, 100.0, -50.0);
                    stand = hit.is_some_and(|(_, tag)| tag == STRUCTURE);
                }
                no_stand += i32::from(!stand);
            }
        }
        if let Some((x, z)) = holes.first() {
            out.push(format!(
                "The field has a hole or a gap in the ground, for example at X {x:.0}, Y {z:.0} in \
                 Blender. The ball falls through there"
            ));
        }
        if open > 0 {
            out.push(format!(
                "There is no wall at all in {open} of {ways} directions from home, so a ball can \
                 roll out of the park"
            ));
        }
        if no_stand > 0 {
            out.push(format!(
                "In {no_stand} of {ways} directions there is no structure to land on within 40 \
                 units behind the wall. A fly ball is a home run only when it comes down on a \
                 surface named structure"
            ));
        }
        out
    }
}

/// How near the fair part of a line comes to home, seen from above.
fn from_home(a: P3, b: P3) -> f64 {
    let mut ends = Some(([a[0], a[2]], [b[0], b[2]]));
    for side in [1.0, -1.0] {
        ends = ends.and_then(|(a, b)| {
            // more than 0 in foul ground
            let out = |p: [f64; 2]| side * p[0] - p[1] - LINE;
            let (oa, ob) = (out(a), out(b));
            let k = oa / (oa - ob);
            let cut = [a[0] + (b[0] - a[0]) * k, a[1] + (b[1] - a[1]) * k];
            match (oa > 0.0, ob > 0.0) {
                (false, false) => Some((a, b)),
                (true, false) => Some((cut, b)),
                (false, true) => Some((a, cut)),
                (true, true) => None,
            }
        });
    }
    let Some((a, b)) = ends else {
        return f64::INFINITY;
    };
    let way = [b[0] - a[0], b[1] - a[1]];
    let long = way[0] * way[0] + way[1] * way[1];
    let k = match long > 0.0 {
        true => (-(a[0] * way[0] + a[1] * way[1]) / long).clamp(0.0, 1.0),
        false => 0.0,
    };
    (a[0] + way[0] * k).hypot(a[1] + way[1] * k)
}

/// The surface that a material's name stands for. With words for several, the last counts.
fn surface(name: &str) -> Option<Option<u16>> {
    let mut words: Vec<String> = vec![String::new()];
    let mut small = false;
    for c in name.chars() {
        if !c.is_alphabetic() || (small && c.is_uppercase()) {
            words.push(String::new());
        }
        if c.is_alphabetic() {
            words.last_mut()?.extend(c.to_lowercase());
        }
        small = c.is_lowercase();
    }
    words.retain(|w| !w.is_empty());
    let mut found = None;
    let mut i = 0;
    while i < words.len() {
        let at = |w: &[&str]| words[i..].iter().zip(w).filter(|(a, b)| a == b).count() == w.len();
        match WORDS.iter().find(|(w, _)| at(w)) {
            Some((w, tag)) => {
                found = Some(*tag);
                i += w.len();
            }
            None => i += 1,
        }
    }
    found
}

/// Cuts a triangle along the foul lines, and marks the parts in foul ground.
fn cut(t: [P3; 3], tag: u16, out: &mut Vec<([P3; 3], u16)>) {
    // a foul pole is always fair
    if tag == FOUL_POLE {
        out.push((t, tag));
        return;
    }
    let mut fair = t.to_vec();
    let mut add = |shape: &[P3], tag: u16| {
        for i in 2..shape.len() {
            let t = [shape[0], shape[i - 1], shape[i]];
            if facing(&t).is_some() {
                out.push((t, tag));
            }
        }
    };
    for side in [1.0, -1.0] {
        let past = |p: &P3| side * p[0] - p[2] - LINE;
        let (mut kept, mut foul) = (Vec::new(), Vec::new());
        for i in 0..fair.len() {
            let (a, b) = (fair[i], fair[(i + 1) % fair.len()]);
            let (pa, pb) = (past(&a), past(&b));
            if pa <= 0.0 {
                kept.push(a);
            }
            if pa >= 0.0 {
                foul.push(a);
            }
            if pa * pb < 0.0 {
                // counted from the same end for both triangles of a side, so no gap opens
                let (a, b, pa, pb) = match a < b {
                    true => (a, b, pa, pb),
                    false => (b, a, pb, pa),
                };
                let k = pa / (pa - pb);
                let p = [0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * k);
                kept.push(p);
                foul.push(p);
            }
        }
        add(&foul, tag | FOUL);
        fair = kept;
    }
    add(&fair, tag);
}

/// The collision that a scene's parts make, and what to tell about it.
fn from_scene(scene: &Scene) -> Result<(Park, Vec<String>)> {
    let mut park = Park::default();
    let mut unknown = BTreeSet::new();
    let mut left_out = BTreeSet::new();
    let mut whole = 0;
    for m in &scene.meshes {
        for part in &m.parts {
            if part.triangles.is_empty() {
                continue;
            }
            let name = part.material.as_deref().unwrap_or_default();
            let tag = match surface(name) {
                Some(Some(tag)) => tag,
                Some(None) => {
                    left_out.insert(name);
                    continue;
                }
                None => {
                    unknown.insert(match name {
                        "" => format!("the material of {}, which has no name", m.node),
                        n => n.to_string(),
                    });
                    continue;
                }
            };
            let both = part
                .material_index
                .and_then(|i| scene.materials.get(i))
                .is_none_or(|m| m.both_sides);
            let points: Vec<P3> = part
                .positions
                .iter()
                .map(|p| {
                    let p = p.map(f64::from);
                    let at = |r: usize| {
                        let w = &m.world[r];
                        w[0] * p[0] + w[1] * p[1] + w[2] * p[2] + w[3]
                    };
                    // the game's y points down, and its z into the field
                    [at(0), -at(1), -at(2)]
                })
                .collect();
            let w = &m.world;
            let row = |r: usize| [w[r][0], w[r][1], w[r][2]];
            let mirrored = dot(row(0), cross(row(1), row(2))) < 0.0;
            for t in &part.triangles {
                let [a, b, c] = t.map(|i| points[i]);
                let mut t = if mirrored { [a, c, b] } else { [a, b, c] };
                let Some(n) = facing(&t) else { continue };
                whole += 1;
                let floor = GROUND.contains(&tag) && n[1].abs() > 0.1;
                if floor && n[1] > 0.0 {
                    t.swap(1, 2);
                }
                cut(t, tag, &mut park.triangles);
                if both && !floor {
                    cut([t[0], t[2], t[1]], tag, &mut park.triangles);
                }
            }
        }
    }
    if !unknown.is_empty() {
        let mut names: Vec<String> = unknown.into_iter().collect();
        let more = names.len().saturating_sub(12);
        names.truncate(12);
        let more = match more {
            0 => String::new(),
            n => format!(" and {n} more"),
        };
        bail!(
            "the name of a material has to say what the surface is, and these don't: {}{more}. \
             Use {NAMES}, with other words if you like, or \"no collision\" for something that \
             the ball should go through",
            names.join(", ")
        );
    }
    ensure!(
        !park.triangles.is_empty(),
        "the file has no surfaces to make collision from"
    );
    let mut notes = Vec::new();
    if !left_out.is_empty() {
        let names: Vec<&str> = left_out.into_iter().collect();
        notes.push(format!("Left out: {}", names.join(", ")));
    }
    if whole > 5000 {
        notes.push(format!(
            "{whole} triangles is more than any original park has (4,074), and a match may slow \
             down. A simpler shape works as well for the ball"
        ));
    }
    Ok((park, notes))
}

/// The section with a stadium's collision.
fn section(st: &Store, e: &Entry) -> Result<Section> {
    let path = st.paths.get(&e.id).map(String::as_str).unwrap_or_default();
    ensure!(is_stadium(path), "this file is not a stadium");
    table(st, e)
}

fn table(st: &Store, e: &Entry) -> Result<Section> {
    let info = st.info(e)?;
    let s = info.sections.iter().find(|s| is_table(s.magic));
    s.cloned().context("this stadium has no collision")
}

/// Whether the entry is a stadium with collision to replace.
pub fn has(st: &Store, e: &Entry) -> bool {
    section(st, e).is_ok()
}

/// A stadium's file with new collision.
#[derive(Debug)]
pub struct Imported {
    pub data: Vec<u8>,
    pub triangles: usize,
    /// how many triangles of each surface
    pub surfaces: BTreeMap<String, usize>,
    pub notes: Vec<String>,
}

/// The entry's file with the collision that the glTF file `glb` describes.
pub fn import(st: &Store, e: &Entry, glb: &[u8]) -> Result<Imported> {
    let s = section(st, e)?;
    let (park, mut notes) = from_scene(&Scene::read(glb)?)?;
    if original(st, e).is_some_and(|p| p.warnings().is_empty()) {
        notes.extend(park.warnings());
    }
    let mut surfaces = BTreeMap::new();
    let mut triangles = Vec::new();
    for (t, tag) in &park.triangles {
        *surfaces.entry(collision::surface_name(*tag)).or_default() += 1;
        triangles.push((t.map(|p| p.map(|v| v as f32)), *tag));
    }
    let new = collision::write(&triangles)?;
    let info = st.info(e)?;
    let data = rebuild_container(
        &st.data(e)?,
        &info.sections,
        &HashMap::from([(s.index, new)]),
    )?;
    Ok(Imported {
        data,
        triangles: triangles.len(),
        surfaces,
        notes,
    })
}

/// The collision that came with the game. Two minigames play in parks without a fence or a whole
/// field, where the warnings don't fit.
fn original(st: &Store, e: &Entry) -> Option<Park> {
    let e = st.as_it_was(e).ok()?;
    let s = table(st, &e).ok()?;
    let data = st.data(&e).ok()?;
    let end = (s.offset + s.size).min(data.len());
    let (triangles, tags, _) = collision::triangles(&data[s.offset..end]).ok()?;
    let corners = |t: &collision::Triangle| [t.0, t.1, t.2].map(|p| [p.0, p.1, p.2]);
    let triangles = triangles.iter().map(corners).zip(tags).collect();
    Some(Park { triangles })
}

/// A stadium's collision as a glTF file that `import` takes: one mesh for each surface.
pub fn export(st: &Store, e: &Entry) -> Result<Vec<u8>> {
    let s = section(st, e)?;
    let data = st.data(e)?;
    let end = (s.offset + s.size).min(data.len());
    let (triangles, tags, _) = collision::triangles(&data[s.offset..end])?;
    let mut by_surface: BTreeMap<u16, Vec<[f32; 3]>> = BTreeMap::new();
    for (t, tag) in triangles.iter().zip(tags) {
        let corners = by_surface.entry(tag & !FOUL).or_default();
        corners.extend([t.0, t.1, t.2].map(|p| [p.0 as f32, -p.1 as f32, -p.2 as f32]));
    }
    Ok(to_glb(&by_surface))
}

fn color(tag: u16) -> [f64; 3] {
    match tag {
        GRASS => [0.10, 0.45, 0.10],
        WALL => [0.70, 0.35, 0.05],
        STRUCTURE => [0.35, 0.35, 0.40],
        FOUL_POLE => [0.90, 0.80, 0.10],
        UNCLIMBABLE_WALL => [0.65, 0.05, 0.05],
        DIRT => [0.40, 0.20, 0.08],
        PIT_WALL => [0.25, 0.08, 0.35],
        PIT => [0.08, 0.02, 0.12],
        ROUGH => [0.45, 0.50, 0.10],
        WATER => [0.05, 0.30, 0.75],
        _ => [0.80, 0.10, 0.50],
    }
}

fn to_glb(surfaces: &BTreeMap<u16, Vec<[f32; 3]>>) -> Vec<u8> {
    let mut bin = Vec::new();
    let (mut nodes, mut meshes, mut materials) = (Vec::new(), Vec::new(), Vec::new());
    let (mut views, mut accessors) = (Vec::new(), Vec::new());
    for (i, (tag, points)) in surfaces.iter().enumerate() {
        let name = collision::surface_name(*tag);
        // corners at the same place are one point, so Blender gets a joined mesh
        let mut known: HashMap<[u32; 3], u32> = HashMap::new();
        let mut unique: Vec<[f32; 3]> = Vec::new();
        let corners: Vec<u32> = points
            .iter()
            .map(|p| {
                *known.entry(p.map(f32::to_bits)).or_insert_with(|| {
                    unique.push(*p);
                    unique.len() as u32 - 1
                })
            })
            .collect();
        let edge = |f: fn(f32, f32) -> f32| {
            unique
                .iter()
                .copied()
                .reduce(|a, b| [f(a[0], b[0]), f(a[1], b[1]), f(a[2], b[2])])
        };
        let mut view = |bytes: Vec<u8>, target: u32| {
            views.push(json!({
                "buffer": 0, "byteOffset": bin.len(), "byteLength": bytes.len(), "target": target,
            }));
            bin.extend(bytes);
        };
        let bytes = unique.iter().flatten().flat_map(|v| v.to_le_bytes());
        view(bytes.collect(), 34962);
        view(
            corners.iter().flat_map(|c| c.to_le_bytes()).collect(),
            34963,
        );
        accessors.push(json!({
            "bufferView": 2 * i, "componentType": 5126, "count": unique.len(), "type": "VEC3",
            "min": edge(f32::min), "max": edge(f32::max),
        }));
        accessors.push(json!({
            "bufferView": 2 * i + 1, "componentType": 5125, "count": corners.len(),
            "type": "SCALAR",
        }));
        let [r, g, b] = color(*tag);
        materials.push(json!({
            "name": name,
            "pbrMetallicRoughness": {
                "baseColorFactor": [r, g, b, 1.0], "metallicFactor": 0.0, "roughnessFactor": 1.0,
            },
        }));
        meshes.push(json!({
            "name": name,
            "primitives": [{
                "attributes": {"POSITION": 2 * i}, "indices": 2 * i + 1, "material": i,
            }],
        }));
        nodes.push(json!({"name": name, "mesh": i}));
    }
    let all: Vec<usize> = (0..nodes.len()).collect();
    let doc = json!({
        "asset": {"version": "2.0", "generator": "MSSB Editor"},
        "scene": 0, "scenes": [{"nodes": all}],
        "nodes": nodes, "meshes": meshes, "materials": materials,
        "accessors": accessors, "bufferViews": views, "buffers": [{"byteLength": bin.len()}],
    });
    let mut text = doc.to_string().into_bytes();
    text.resize(text.len().next_multiple_of(4), b' ');
    let mut out = b"glTF".to_vec();
    let size = 12 + 8 + text.len() + 8 + bin.len();
    for n in [2, size as u32, text.len() as u32] {
        out.extend(n.to_le_bytes());
    }
    out.extend(b"JSON");
    out.extend(text);
    out.extend((bin.len() as u32).to_le_bytes());
    out.extend(b"BIN\0");
    out.extend(bin);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collision::SURFACES;

    /// A park of quads: a field, a wall 100 units away on all sides of fair ground, and a stand.
    fn quads(all: &[(&str, [P3; 4])]) -> Vec<u8> {
        let mut by = BTreeMap::new();
        for (name, q) in all {
            let tag = surface(name).unwrap().unwrap();
            let at = |i: usize| q[i].map(|v| v as f32);
            let list: &mut Vec<[f32; 3]> = by.entry(tag).or_default();
            list.extend([at(0), at(1), at(2), at(0), at(2), at(3)]);
        }
        to_glb(&by)
    }

    // in the file's space: y is up, and the field is towards -z
    const FIELD: [P3; 4] = [
        [-120.0, 0.0, 20.0],
        [120.0, 0.0, 20.0],
        [120.0, 0.0, -100.0],
        [-120.0, 0.0, -100.0],
    ];
    const FENCE: [P3; 4] = [
        [-120.0, 0.0, -100.0],
        [120.0, 0.0, -100.0],
        [120.0, 8.0, -100.0],
        [-120.0, 8.0, -100.0],
    ];
    const STAND: [P3; 4] = [
        [-120.0, 8.0, -100.0],
        [120.0, 8.0, -100.0],
        [120.0, 20.0, -160.0],
        [-120.0, 20.0, -160.0],
    ];

    fn made(all: &[(&str, [P3; 4])]) -> (Park, Vec<String>) {
        let (park, _) = from_scene(&Scene::read(&quads(all)).unwrap()).unwrap();
        let notes = park.warnings();
        (park, notes)
    }

    #[test]
    fn names_say_the_surface() {
        assert_eq!(surface("Grass.001"), Some(Some(GRASS)));
        assert_eq!(surface("DirtInfield"), Some(Some(DIRT)));
        assert_eq!(surface("brick_wall"), Some(Some(WALL)));
        assert_eq!(surface("Unclimbable wall 2"), Some(Some(UNCLIMBABLE_WALL)));
        assert_eq!(surface("pit-wall"), Some(Some(PIT_WALL)));
        assert_eq!(surface("grass wall"), Some(Some(WALL)));
        assert_eq!(surface("glass, no collision"), Some(None));
        assert_eq!(surface("wallpaper"), None);
        assert_eq!(surface(""), None);
        for (tag, name) in &SURFACES[1..] {
            assert_eq!(surface(name), Some(Some(*tag)), "{name}");
        }
    }

    #[test]
    fn a_good_park_has_no_warnings() {
        let (park, notes) = made(&[("grass", FIELD), ("wall", FENCE), ("structure", STAND)]);
        assert_eq!(notes, Vec::<String>::new());
        // the field is cut at the lines
        let foul = |x: f64, z: f64| {
            let t = park.triangles.iter().filter(|t| t.1 & !FOUL == GRASS);
            let mut t = t.filter(|(t, _)| {
                let side = |a: P3, b: P3| (b[0] - a[0]) * (z - a[2]) - (b[2] - a[2]) * (x - a[0]);
                let s = [side(t[0], t[1]), side(t[1], t[2]), side(t[2], t[0])];
                s.iter().all(|v| *v > 0.0) || s.iter().all(|v| *v < 0.0)
            });
            t.next().unwrap().1 & FOUL != 0
        };
        assert!(!foul(30.0, 31.0) && !foul(-30.0, 31.0));
        assert!(foul(30.0, 29.0) && foul(-30.0, 29.0) && foul(1.0, -7.0));
    }

    #[test]
    fn mistakes_are_told() {
        let near = FENCE.map(|p| [p[0], p[1], p[2] + 45.0]);
        let (_, notes) = made(&[("grass", FIELD), ("wall", near)]);
        let has = |s: &str| assert!(notes.iter().any(|n| n.contains(s)), "{s}: {notes:?}");
        has("A wall in fair ground is 55 units from home");
        has("between home and the left fielder, the center fielder, the right fielder");
        has("31 of 31 directions there is no structure");

        let half = FIELD.map(|p| [p[0].min(5.0), p[1], p[2]]);
        let (_, notes) = made(&[("grass", half), ("structure", STAND)]);
        let has = |s: &str| assert!(notes.iter().any(|n| n.contains(s)), "{s}: {notes:?}");
        has("no ground at height 0 for first base");
        has("hole or a gap");
        has("no wall at all in 31 of 31");
        // a wall in the field doesn't hide the stand
        let block = [
            [-9.0, 0.0, -50.0],
            [9.0, 0.0, -50.0],
            [9.0, 5.0, -50.0],
            [-9.0, 5.0, -50.0],
        ];
        let all = [
            ("grass", FIELD),
            ("wall", FENCE),
            ("structure", STAND),
            ("wall", block),
        ];
        let notes = made(&all).1;
        assert_eq!(notes.len(), 2, "{notes:?}");
        // a wall in foul ground can be near
        let dugout = [
            [-20.0, 0.0, 5.0],
            [-10.0, 0.0, 5.0],
            [-10.0, 3.0, 5.0],
            [-20.0, 3.0, 5.0],
        ];
        let all = [
            ("grass", FIELD),
            ("wall", FENCE),
            ("structure", STAND),
            ("wall", dugout),
        ];
        assert_eq!(made(&all).1, Vec::<String>::new());
    }

    #[test]
    fn ground_faces_up_and_walls_can_have_two_sides() {
        let mut turned = FIELD;
        turned.reverse();
        let (park, _) = made(&[("grass", turned)]);
        assert!(park.below(0.0, 50.0, 1.0, -1.0).is_some());

        let mut scene = Scene::read(&quads(&[("wall", FENCE)])).unwrap();
        let ways = |park: &Park| {
            let (a, b) = ([0.0, -1.0, 90.0], [0.0, -1.0, 110.0]);
            (park.hit(a, b).is_some(), park.hit(b, a).is_some())
        };
        assert_eq!(ways(&from_scene(&scene).unwrap().0), (true, false));
        scene.materials[0].both_sides = true;
        assert_eq!(ways(&from_scene(&scene).unwrap().0), (true, true));
    }

    #[test]
    fn unknown_names_are_refused() {
        let mut scene = Scene::read(&quads(&[("wall", FENCE)])).unwrap();
        scene.meshes[0].parts[0].material = Some("Bricks".into());
        let e = from_scene(&scene).err().unwrap().to_string();
        assert!(e.contains("these don't: Bricks. Use grass"), "{e}");
    }
}
