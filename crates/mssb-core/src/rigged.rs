//! How the points of a new model move: the bones of a character's body and the shapes of its
//! face, from a glTF file to the lists of `skin.rs` and `morph.rs`.
//!
//! A glTF file knows bones and shapes by name. The game's animations know them by number, so the
//! names of the original's export are what a new file has to keep. Shapes of texture coordinates,
//! which move a character's eyes, don't exist in glTF: the new model gets the original's.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use anyhow::{ensure, Context, Result};

use crate::c3::{invert, mul, unit, xform, Mat4, IDENTITY};
use crate::geo::Object;
use crate::glb::{Joint, Part, PlacedMesh, Scene};
use crate::gltf::shape_name;
use crate::morph::{Morph, Moved, Target};
use crate::remodel::{determinant, plain, upright};
use crate::skin::{self, Skin};
use crate::surface::{build_tagged, Surface, Tags};

/// What moves the points of a model.
#[derive(Debug, Clone, Default)]
pub struct Rig {
    pub skin: Option<Skin>,
    pub morph: Option<Morph>,
}

/// The bones of a point with their weights, the largest first.
type Weights = Vec<(u16, u16)>;

/// A shape that adds no more than this to a point or to its normal leaves it where it is. The finest
/// steps of a point's numbers are 0.00006, and two rounded normals can be 0.003 apart.
const STILL_POINT: f32 = 0.00003;
const STILL_NORMAL: f32 = 0.003;

/// How one point moves.
#[derive(Debug, Clone, Default)]
struct Motion {
    weights: Weights,
    /// What each shape adds to the point and its normal. Empty for a point that stays.
    shapes: Vec<[f32; 6]>,
}

/// A corner of the original whose texture coordinates may move.
struct Eye {
    at: [f32; 2],
    position: [f32; 3],
    tag: usize,
}

/// Collects how the points of a new model move. Each different way has a number, which is the
/// tag of the corners that move so. 0 is not to move.
pub struct Motions {
    points: Vec<Motion>,
    coords: Vec<Vec<[f32; 2]>>,
    known: HashMap<(bool, Vec<u32>), usize>,
    /// by material
    eyes: HashMap<String, Vec<Eye>>,
    /// how many shapes the model has
    count: usize,
    /// Whether points, and texture coordinates, go from shape to shape at once.
    sudden: [bool; 2],
    moved: Vec<Moved>,
}

impl Motions {
    /// `parts` has the number of each part's object, and its materials with their surfaces.
    pub fn new<'a>(
        rig: &Rig,
        old: &[Object],
        parts: impl Iterator<Item = (usize, Vec<(&'a str, &'a Surface)>)>,
    ) -> Motions {
        let none = Morph::default();
        let morph = rig.morph.as_ref().unwrap_or(&none);
        let sudden = |eyes: bool| morph.moved.iter().any(|m| is_eye(m) == eyes && m.sudden);
        let mut out = Motions {
            points: vec![Motion::default()],
            coords: vec![Vec::new()],
            known: HashMap::new(),
            eyes: HashMap::new(),
            count: morph.shapes,
            sudden: [sudden(false), sudden(true)],
            moved: Vec::new(),
        };
        let mut drawn = BTreeSet::new();
        for (object, surfaces) in parts {
            drawn.insert(object);
            let own = |m: &&Moved| m.target == Target::Coords(object as u16);
            let Some(m) = morph.moved.iter().find(own) else {
                continue;
            };
            let Some(array) = old[object].coords.first().map(|c| &c.array) else {
                continue;
            };
            let scale = f32::from(1u16 << (array.format & 0xF));
            for (material, s) in surfaces {
                for c in s.triangles.iter().flatten() {
                    let Some(at) = c.coords[0] else { continue };
                    let to = (0..morph.shapes).filter_map(|n| {
                        let v = m.at(c.tags[1], n)?;
                        Some([0, 1].map(|i| f32::from(v[i]) / scale - at[i]))
                    });
                    let tag = out.coords_tag(to.collect());
                    let eyes = out.eyes.entry(material.to_string()).or_default();
                    eyes.push(Eye {
                        at,
                        position: c.position,
                        tag,
                    });
                }
            }
        }
        out.eyes.retain(|_, e| e.iter().any(|e| e.tag != 0));
        // objects that draw nothing stay as they are
        let kept = |m: &&Moved| match m.target {
            Target::Points(n) | Target::Coords(n) => !drawn.contains(&n.into()),
            Target::Added(_) | Target::Other(..) => false,
        };
        out.moved = morph.moved.iter().filter(kept).cloned().collect();
        out
    }

    fn coords_tag(&mut self, to: Vec<[f32; 2]>) -> usize {
        if to.as_flattened().iter().all(|&v| v == 0.0) {
            return 0;
        }
        let key = to.as_flattened().iter().map(|v| v.to_bits()).collect();
        *self.known.entry((true, key)).or_insert_with(|| {
            self.coords.push(to);
            self.coords.len() - 1
        })
    }

    fn points_tag(&mut self, m: Motion) -> usize {
        if m.weights.is_empty() && m.shapes.is_empty() {
            return 0;
        }
        let weights = m.weights.iter();
        let weights = weights.map(|w| u32::from(w.0) << 16 | u32::from(w.1));
        let shapes = m.shapes.as_flattened().iter().map(|v| v.to_bits());
        let key = weights.chain([u32::MAX]).chain(shapes).collect();
        *self.known.entry((false, key)).or_insert_with(|| {
            self.points.push(m);
            self.points.len() - 1
        })
    }

    /// The tags of the points of `p`, which gets to its object through `matrix`, or each point
    /// its own way. `weights` is empty for a part that no skeleton bends.
    pub fn points(
        &mut self,
        p: &Part,
        matrix: &Mat4,
        ways: &[Mat4],
        weights: Vec<Weights>,
    ) -> Vec<usize> {
        let all_up = upright(matrix);
        let bends = !weights.is_empty();
        let mut weights = weights.into_iter();
        let mut out = Vec::with_capacity(p.positions.len());
        for i in 0..p.positions.len() {
            let way = ways.get(i).unwrap_or(matrix);
            let up = ways.get(i).map_or(all_up, upright);
            let to_unit = |n: [f64; 3]| unit(xform(&up, n, 0.0));
            let mut shapes = vec![[0.0; 6]; self.count];
            for s in &p.shapes {
                let Some(to) = shape_number(&s.name).and_then(|n| shapes.get_mut(n)) else {
                    continue;
                };
                if let Some(d) = s.positions.get(i) {
                    let d = xform(way, d.map(f64::from), 0.0);
                    (0..3).for_each(|k| to[k] = d[k] as f32);
                }
                // only a body has its normals in the same array
                let normals = (p.normals.get(i), s.normals.get(i));
                if let (true, (Some(n), Some(d))) = (bends, normals) {
                    if d.iter().any(|&v| v != 0.0) {
                        let a = to_unit(n.map(f64::from));
                        let b = to_unit([0, 1, 2].map(|k| f64::from(n[k]) + f64::from(d[k])));
                        (0..3).for_each(|k| to[3 + k] = (b[k] - a[k]) as f32);
                    }
                }
            }
            // what is left of rounding in other programs
            for s in shapes
                .as_flattened_mut()
                .as_chunks_mut::<3>()
                .0
                .chunks_mut(2)
            {
                for (part, still) in s.iter_mut().zip([STILL_POINT, STILL_NORMAL]) {
                    if part.iter().all(|v| v.abs() <= still) {
                        *part = [0.0; 3];
                    }
                }
            }
            if shapes.as_flattened().iter().all(|&v| v == 0.0) {
                shapes.clear();
            }
            out.push(self.points_tag(Motion {
                weights: weights.next().unwrap_or_default(),
                shapes,
            }));
        }
        out
    }

    /// The tags of the texture coordinates of `p`, which has one of the original's materials:
    /// what is nearest in its picture moved like this.
    pub fn coords(&self, p: &Part, material: &str) -> Vec<usize> {
        let (Some(eyes), Some(coords)) = (self.eyes.get(material), p.coords.first()) else {
            return Vec::new();
        };
        let far =
            |a: &[f32], b: &[f32]| -> f32 { a.iter().zip(b).map(|(a, b)| (a - b).powi(2)).sum() };
        let near = |(at, position): (&[f32; 2], &[f32; 3])| {
            let from = |e: &Eye| {
                let in_picture = far(&e.at, at);
                // the same place as far as the console's numbers can tell
                let in_picture = if in_picture < 1e-7 { 0.0 } else { in_picture };
                (in_picture, far(&e.position, position))
            };
            let best = eyes.iter().min_by(|a, b| {
                let (a, b) = (from(a), from(b));
                a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1))
            });
            best.map_or(0, |e| e.tag)
        };
        coords.iter().zip(&p.positions).map(near).collect()
    }

    /// `build` for an object whose corners have tags of these motions. Returns its skin when a
    /// skeleton bends it.
    pub fn build(
        &mut self,
        number: usize,
        like: &Object,
        all: &[Surface],
    ) -> Result<(Object, Option<Skin>)> {
        let mut reach: f32 = 0.0;
        for c in all.iter().flat_map(|s| s.triangles.iter().flatten()) {
            for s in &self.points[c.tags[0]].shapes {
                (0..3).for_each(|k| reach = reach.max((c.position[k] + s[k]).abs()));
            }
        }
        let mut bent: Option<Skin> = None;
        let motions = &self.points;
        let mut bind = |o: &Object, tags: &[usize]| {
            let weights = tags.iter().map(|&t| motions[t].weights.clone());
            let weights: Vec<Weights> = weights.collect();
            let points = skin::points(&o.positions.data);
            let (skin, order) = skin::bind(&points, &weights, o.positions.format & 0xF)?;
            bent = Some(skin);
            Ok(order)
        };
        let mut corners = all.iter().flat_map(|s| s.triangles.iter().flatten());
        let bends = corners.any(|c| !motions[c.tags[0]].weights.is_empty());
        let (object, tags) = match bends {
            true => build_tagged(like, all, reach, Some(&mut bind))?,
            false => build_tagged(like, all, reach, None)?,
        };
        self.keep(number, &object, &tags, bent.as_ref())?;
        Ok((object, bent))
    }

    /// Keeps the shapes of a new object.
    fn keep(&mut self, number: usize, o: &Object, tags: &Tags, skin: Option<&Skin>) -> Result<()> {
        let number = u16::try_from(number)?;
        let width = o.positions.width.into();
        let scale = f32::from(1u16 << (o.positions.format & 0xF));
        let mut points = BTreeMap::new();
        for (i, tag) in tags.points.iter().enumerate() {
            let motion = tag.map(|t| &self.points[t]);
            let Some(m) = motion.filter(|m| !m.shapes.is_empty()) else {
                continue;
            };
            let rest = numbers(&o.positions.data[i * o.positions.stride..], width);
            let to = m.shapes.iter().map(|s| &s[..]);
            points.insert(i as u16, shifted(&rest, to, scale));
        }
        let mut coords = BTreeMap::new();
        if let Some(c) = o.coords.first() {
            let scale = f32::from(1u16 << (c.array.format & 0xF));
            for (i, &tag) in tags.coords.iter().enumerate().filter(|t| *t.1 != 0) {
                let rest = numbers(&c.array.data[i * c.array.stride..], 2);
                let to = self.coords[tag].iter().map(|s| &s[..]);
                coords.insert(i as u16, shifted(&rest, to, scale));
            }
        }
        // an added list has its own copy of the points
        let mut added = Vec::new();
        for (n, a) in skin.iter().flat_map(|s| s.added.iter().enumerate()) {
            let own = a.numbers.iter().enumerate();
            let own = own.filter_map(|(i, p)| Some((i as u16, points.get(p)?.clone())));
            added.push((Target::Added(n as u16), 6, false, own.collect()));
        }
        let first = [(Target::Points(number), width, false, points)];
        let last = [(Target::Coords(number), 2, true, coords)];
        for (target, width, eyes, values) in first.into_iter().chain(added).chain(last) {
            if !values.is_empty() {
                self.moved.push(Moved {
                    target,
                    width,
                    sudden: self.sudden[usize::from(eyes)],
                    values,
                });
            }
        }
        Ok(())
    }

    /// The shapes of the new model. What it lost goes to `notes`.
    pub fn finish(self, old: &Rig, objects: &[Object], notes: &mut Vec<String>) -> Option<Morph> {
        let was = old.morph.as_ref()?;
        let has = |all: &[Moved], eyes: bool| all.iter().any(|m| is_eye(m) == eyes);
        if has(&was.moved, false) && !has(&self.moved, false) {
            notes.push(format!(
                "The file has no shape keys with the names {} to {}, so the face or the hand of \
                 this model keeps one shape.",
                shape_name(1),
                shape_name(was.shapes.saturating_sub(1))
            ));
        }
        if has(&was.moved, true) && !has(&self.moved, true) {
            notes.push(
                "The file doesn't use the material of the eyes, so the eyes won't move.".into(),
            );
        }
        let mut moved = self.moved;
        if moved.is_empty() {
            // a file of shapes has to have one: a point that stays where it is
            let has_points = |o: &(usize, &Object)| !o.1.positions.is_empty();
            let (n, o) = objects.iter().enumerate().find(has_points)?;
            let rest = numbers(&o.positions.data, o.positions.width.into());
            moved.push(Moved {
                target: Target::Points(n as u16),
                width: rest.len(),
                sudden: true,
                values: BTreeMap::from([(0, rest.repeat(was.shapes))]),
            });
        }
        Some(Morph {
            shapes: was.shapes,
            moved,
        })
    }
}

fn is_eye(m: &Moved) -> bool {
    matches!(m.target, Target::Coords(_))
}

fn numbers(data: &[u8], n: usize) -> Vec<i16> {
    let all = data.as_chunks::<2>().0.iter().take(n);
    all.map(|b| i16::from_be_bytes(*b)).collect()
}

/// `rest` in each shape.
fn shifted<'a>(rest: &[i16], shapes: impl Iterator<Item = &'a [f32]>, scale: f32) -> Vec<i16> {
    let one = |(&v, d): (&i16, &f32)| (f32::from(v) + d * scale).round() as i16;
    shapes.flat_map(|s| rest.iter().zip(s).map(one)).collect()
}

/// The number of a shape by its name in a file.
fn shape_number(name: &str) -> Option<usize> {
    let end = name.strip_prefix("shape")?;
    let digits = end.trim_start_matches([' ', '_']).split('.').next()?;
    digits.parse().ok()
}

/// Where a skeleton at rest puts the mesh it bends.
pub fn at_rest(joints: &[Joint]) -> Option<Mat4> {
    // a bone that hides what it moves has no size, and can't tell
    let whole = |m: &Mat4| determinant(m).abs() > 1e-9;
    let j = joints
        .iter()
        .find(|j| whole(&j.world) && whole(&j.to_bone))?;
    Some(mul(&j.world, &j.to_bone))
}

/// The skeleton of the original, by the names in its export.
pub struct Bones<'a> {
    pub joints: &'a [Joint],
}

/// A mesh of a file on the game's skeleton.
#[derive(Debug, Default)]
pub struct Bound {
    /// the bone for each of the file's
    to: Vec<Option<u16>>,
    /// What the file did to the points of each bone that it has in another place, in the space
    /// of the game's body. Empty when it has them all where the game does.
    far: HashMap<u16, Mat4>,
    /// the bone that the whole mesh hangs from
    whole: Option<u16>,
}

impl Bones<'_> {
    fn find(&self, name: &str) -> Option<u16> {
        let at = |n: &str| self.joints.iter().position(|j| j.name == n);
        let found = at(name).or_else(|| at(plain(name)));
        found.map(|i| i as u16)
    }

    fn name(&self, bone: u16) -> &str {
        &self.joints[usize::from(bone)].name
    }

    /// Where `m` is in the scene with its bone as large as the game has it. Blender's bones have no
    /// size of their own, and it leaves that out of an export, so what hangs from a small bone
    /// comes back large.
    pub fn sized(&self, m: &PlacedMesh, file: &Scene) -> Mat4 {
        let ratio = |bone: u16, world: &Mat4| {
            let (a, b) = (
                determinant(&self.joints[usize::from(bone)].world).abs(),
                determinant(world).abs(),
            );
            (a > 1e-9 && b > 1e-9).then(|| (a / b).cbrt())
        };
        let mut above = m.above.iter();
        let own = above.find_map(|(name, world)| Some((self.find(name)?, world)));
        let Some((bone, world)) = own else {
            return m.world;
        };
        // a skeleton that is larger as a whole stays so
        let mut all = file.skeletons.iter().flatten();
        let whole = all.find_map(|j| ratio(self.find(&j.name)?, &j.world));
        let by = match (ratio(bone, world), whole) {
            (Some(a), Some(b)) if (a / b - 1.0).abs() > 0.01 => a / b,
            _ => return m.world,
        };
        let mut out = m.world;
        for (r, row) in out.iter_mut().enumerate().take(3) {
            row.iter_mut().for_each(|v| *v *= by);
            row[3] += world[r][3] * (1.0 - by);
        }
        out
    }

    /// Finds the bones that `m` moves with. `joints` is its skeleton in the file, and `matrix`
    /// takes its points to the game's body.
    pub fn bind(
        &self,
        m: &PlacedMesh,
        joints: Option<&Vec<Joint>>,
        matrix: &Mat4,
        notes: &mut Vec<String>,
    ) -> Result<Bound> {
        let Some(joints) = joints else {
            let whole = m.above.iter().find_map(|(name, _)| self.find(name));
            let whole = whole.with_context(|| {
                format!(
                    "{} moves with no bone. Give it an Armature modifier and vertex groups with \
                     the names of the bones, or make a bone its parent. If it has them, check \
                     that Skinning is on in the glTF export",
                    m.node
                )
            })?;
            return Ok(Bound {
                whole: Some(whole),
                ..Bound::default()
            });
        };
        let own: Vec<Option<u16>> = joints.iter().map(|j| self.find(&j.name)).collect();
        let mut to = own.clone();
        let used = m.parts.iter().flat_map(|p| p.weights.iter().flatten());
        let used: BTreeSet<usize> = used.map(|w| w.0).filter(|&i| i < joints.len()).collect();
        let mut folded = Vec::new();
        for &i in used.iter().filter(|&&i| own[i].is_none()) {
            to[i] = joints[i].above.iter().find_map(|n| self.find(n));
            let above = to[i].map_or("none", |b| self.name(b));
            folded.push(format!("{} to {above}", joints[i].name));
        }
        ensure!(
            used.iter().any(|&i| to[i].is_some()),
            "the bones of {} have other names than the game's, which are {}, {} and so on",
            m.node,
            self.joints[0].name,
            self.joints[self.joints.len() - 1].name
        );
        if !folded.is_empty() {
            notes.push(format!(
                "The game has no bone for some of those of {}, so what they move went to the bone \
                 above: {}.",
                m.node,
                folded.join(", ")
            ));
        }
        let far = self.far(joints, &own, &used, matrix, &m.node, notes);
        Ok(Bound {
            to,
            far,
            whole: None,
        })
    }

    /// What the file's skeleton does to the points of each bone in `used`. `own` has the game's
    /// bones for those of the file.
    fn far(
        &self,
        joints: &[Joint],
        own: &[Option<u16>],
        used: &BTreeSet<usize>,
        matrix: &Mat4,
        node: &str,
        notes: &mut Vec<String>,
    ) -> HashMap<u16, Mat4> {
        let is_flat = |m: &Mat4| determinant(m).abs() < 1e-9;
        // each bone at rest, in the file and in the game. One without a size can't tell
        let pairs = joints.iter().zip(own).map(|(j, bone)| {
            let game = &self.joints[usize::from((*bone)?)];
            let whole = !is_flat(&j.to_bone) && !is_flat(&game.to_bone);
            whole.then(|| (mul(matrix, &invert(&j.to_bone)), invert(&game.to_bone)))
        });
        let mut pairs: Vec<Option<(Mat4, Mat4)>> = pairs.collect();
        // the file can have its bones in another unit than the game
        let mut units: Vec<f64> = (pairs.iter().flatten())
            .map(|(a, b)| (determinant(a) / determinant(b)).abs().cbrt())
            .collect();
        units.sort_by(f64::total_cmp);
        let unit = units.get(units.len() / 2).copied().unwrap_or(1.0);
        for (a, _) in pairs.iter_mut().flatten() {
            let rows = a.iter_mut().take(3);
            rows.for_each(|r| r[..3].iter_mut().for_each(|v| *v /= unit));
        }
        let size = (pairs.iter().flatten())
            .flat_map(|(_, b)| [b[0][3], b[1][3], b[2][3]])
            .fold(0.0, |most: f64, v| most.max(v.abs()));

        let mut far = HashMap::new();
        let mut elsewhere = false;
        for &i in used {
            let (Some(bone), Some((a, b))) = (own[i], pairs[i]) else {
                continue;
            };
            let by = [0, 1, 2].map(|r| a[r][3] - b[r][3]);
            let moved = by.iter().any(|v| v.abs() > size * 0.005);
            let column = |m: &Mat4, c: usize| [m[0][c], m[1][c], m[2][c]];
            let axis = |m: &Mat4, c: usize| -> ([f64; 3], f64) {
                let v = column(m, c);
                let long = v.iter().map(|v| v * v).sum::<f64>().sqrt();
                (v.map(|v| v / long), long)
            };
            let mut same = true;
            let mut alike = true;
            for c in 0..3 {
                let ((x, long), (y, want)) = (axis(&a, c), axis(&b, c));
                let cos: f64 = x.iter().zip(y).map(|(x, y)| x * y).sum();
                same &= cos > 0.999 && (long / want - 1.0).abs() < 0.01;
                alike &= cos > 0.5;
            }
            if same && !moved {
                continue;
            }
            // Blender's bones have no size. A bone that has one in the game, and those below it,
            // are elsewhere in every file from Blender, which moves their points to match.
            let game = &self.joints[usize::from(bone)];
            let sized = |j: &Joint| {
                let m = invert(&j.to_bone);
                (0..3).any(|c| (axis(&m, c).1 - 1.0).abs() > 0.01)
            };
            let above = game.above.iter().filter_map(|n| self.find(n));
            let known = above.map(|b| &self.joints[usize::from(b)]).any(sized) || sized(game);
            elsewhere |= moved && !known;
            // the axes of another program's bones say nothing about the points
            let whole = if alike {
                mul(&a, &game.to_bone)
            } else {
                let mut m = IDENTITY;
                (0..3).for_each(|r| m[r][3] = by[r]);
                m
            };
            far.insert(bone, whole);
        }
        if elsewhere {
            notes.push(format!(
                "The bones of {node} are not where the game has them. The game's animations need \
                 its own skeleton, so each point was moved along with its bones."
            ));
        }
        far
    }
}

impl Bound {
    /// The bones of each point of `p`, and the way each one goes to the game's body when that
    /// isn't `matrix`. Counts the points without a bone in `loose`.
    pub fn points(
        &self,
        p: &Part,
        matrix: &Mat4,
        loose: &mut usize,
    ) -> Result<(Vec<Weights>, Vec<Mat4>)> {
        if let Some(b) = self.whole {
            let all = vec![vec![(b, skin::WHOLE)]; p.positions.len()];
            return Ok((all, Vec::new()));
        }
        let mut weights = Vec::with_capacity(p.positions.len());
        let mut ways = Vec::new();
        for i in 0..p.positions.len() {
            let own = p.weights.get(i).into_iter().flatten();
            let own = own.filter_map(|&(j, w)| Some(((*self.to.get(j)?)?, w)));
            let own: Vec<(u16, f32)> = own.collect();
            let all = if own.is_empty() {
                *loose += 1;
                vec![(0, skin::WHOLE)]
            } else {
                skin::shares(&own)?
            };
            if !self.far.is_empty() {
                let mut done = [[0.0; 4]; 4];
                for (b, w) in &all {
                    let m = self.far.get(b).unwrap_or(&IDENTITY);
                    let w = f64::from(*w) / f64::from(skin::WHOLE);
                    for (to, from) in done.as_flattened_mut().iter_mut().zip(m.as_flattened()) {
                        *to += from * w;
                    }
                }
                ways.push(match determinant(&done).abs() < 1e-9 {
                    true => *matrix,
                    false => mul(&invert(&done), matrix),
                });
            }
            weights.push(all);
        }
        Ok((weights, ways))
    }
}
