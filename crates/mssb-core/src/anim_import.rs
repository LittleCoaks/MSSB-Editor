//! Puts an animation of a glTF file in place of one of the game's.
//!
//! The file is one that the editor exported and someone changed, usually in Blender. Programs
//! write a key for every bone on every frame, so each bone is compared with the game's own
//! animation first. A bone that moves as before keeps its track as it is stored. The others get
//! new keys, as few as `anim_curve`'s limits allow, with straight steps between them.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use anyhow::{bail, ensure, Context, Result};
use gltf::animation::util::ReadOutputs;
use gltf::animation::Interpolation;

use crate::anim::{bone_order, parse_bank, unique_names, Key, Sequence, Track, FRAME_RATE};
use crate::anim_curve::{apart, slerp, Mode};
use crate::anim_write::{fewer_keys, RawBank, RawTrack};
use crate::buffers::{self, Files};
use crate::c3::{invert, mul, Bone, Mat4, IDENTITY};
use crate::chars::{SLOTS, SLOT_NAMES, TRACKS};
use crate::copies::copies_of;
use crate::formats::Section;
use crate::glb;
use crate::gltf::bone_names;
use crate::index::Entry;
use crate::park_size;
use crate::rebase::rebuild_container;
use crate::store::Store;
use crate::twins;

/// How far a bone may be from where it was and still count as unchanged, in `anim_curve`'s
/// limits. The export is off by up to one.
const SAME: f64 = 1.5;
/// Frame rates that a program may run at whose frames don't fall on the game's.
const OTHER_RATES: [(f64, &str); 6] = [
    (24.0, "24"),
    (25.0, "25"),
    (24000.0 / 1001.0, "23.976"),
    (30000.0 / 1001.0, "29.97"),
    (48.0, "48"),
    (50.0, "50"),
];
/// How far off a frame a key's time may be, in frames.
const ON_FRAME: f64 = 0.02;
const SET_RATE: &str = "The game runs animations at 30. In Blender, set Frame Rate to 30 fps in \
                        the Output properties before you import the original, and make the \
                        change there";

const SWING: Option<&str> = Some("the end of a swing");
const FIELD: Option<&str> = Some("the end of throws, catches, dives and jumps");
const PITCH: Option<&str> = Some("the end of the windup and the follow-through");
const SCENE: Option<&str> = Some("the end of an animation before the scene goes on");
/// What a character's 19 files are for, and what the game waits for in them. From `model.c`,
/// `animation_dispatch.c` and the scenes in the decomp.
const KINDS: [(&str, Option<&str>); TRACKS] = [
    ("", None),
    ("", None),
    ("batting", SWING),
    ("running", None),
    ("fielding", FIELD),
    ("pitching", PITCH),
    ("catching", None),
    ("", None),
    ("", None),
    ("batting in minigames", SWING),
    ("batting in practice", SWING),
    ("running in practice", None),
    ("running in minigames", None),
    ("fielding in minigames", FIELD),
    ("running in Toy Field", None),
    ("the scenes before a match", SCENE),
    ("the scenes during a match", SCENE),
    ("the scenes after a match", SCENE),
    ("pitching in minigames, practice and Toy Field", PITCH),
];

/// Which animation to replace, and with what.
#[derive(Debug, Clone, Copy)]
pub struct Ask<'a> {
    /// the section of the model whose skeleton the file has
    pub model: usize,
    /// a key of `Store::banks`
    pub bank: &'a str,
    /// the animation's name in the export
    pub name: &'a str,
    /// the new one may be longer or shorter
    pub other_length: bool,
}

/// An animation file with one animation replaced.
#[derive(Debug)]
pub struct Imported {
    pub id: u64,
    pub data: Vec<u8>,
    pub name: String,
    /// how many bones move in another way
    pub bones: usize,
    /// frames
    pub length: f64,
    pub notes: Vec<String>,
}

/// A file that stands in for another when the European game runs at the other rate.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct OtherRate {
    /// the rate that the file asked about is for
    pub hz: u8,
    pub other: u64,
}

/// What to know about an animation file before changing it.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct About {
    /// why its animations can't be replaced
    pub why: Option<String>,
    pub entry: u64,
    /// files with the same bytes, which change with it
    pub copies: Vec<u64>,
    /// what the game uses the file for
    pub used: Vec<&'static str>,
    /// what the game waits for in it
    pub waits: Option<&'static str>,
    /// the characters that move with it
    pub characters: Vec<&'static str>,
    /// the European game uses this file at 50 or at 60 Hz, and that one at the other rate
    pub other_rate: Option<OtherRate>,
    /// the file's size now
    pub size: usize,
    /// how large the game's memory lets it be, for a character's file
    pub largest: Option<usize>,
}

/// The bank of a key: its file, and the section when it is part of one.
struct Place<'a> {
    entry: &'a Entry,
    section: Option<Section>,
}

impl Place<'_> {
    fn find<'a>(st: &'a Store, key: &str) -> Result<Place<'a>> {
        let (id, section) = key.split_once(':').unwrap_or((key, "0"));
        let entry = st.get(id)?;
        let n: usize = section.parse().context("not a section's number")?;
        let section = match entry.kind == "container" {
            true => {
                let info = st.info(entry)?;
                let s = info.sections.iter().find(|s| s.index == n).cloned();
                Some(s.with_context(|| format!("file {id} has no section {n}"))?)
            }
            false => None,
        };
        Ok(Place { entry, section })
    }

    /// The bank in `e`, which is the entry now or as it was.
    fn read(&self, st: &Store, e: &Entry) -> Result<RawBank> {
        let data = st.data(e)?;
        let Some(s) = &self.section else {
            return RawBank::read(&data);
        };
        let info = st.info(e)?;
        let s = info.sections.get(s.index).context("no such section")?;
        let end = (s.offset + s.size).min(data.len());
        RawBank::read(data.get(s.offset..end).context("no such section")?)
    }
}

/// Why nothing in a bank can be replaced.
fn refusal(st: &Store, p: &Place) -> Option<String> {
    let unused = !p.entry.refs.is_empty() && p.entry.refs.iter().all(|r| r.starts_with("scan:"));
    let why = match (p.read(st, p.entry), unused) {
        (Err(_), true) => {
            "the game doesn't use this file, and the editor has only part of it, so its \
             animations can't be replaced"
        }
        (Ok(_), true) => "the game doesn't use this file, so its animations can't be replaced",
        (Err(e), false) => return Some(format!("its animations can't be replaced: {e:#}")),
        (Ok(_), false) => return None,
    };
    Some(why.into())
}

/// How large a character's file can be beside the others as they are now.
fn largest(st: &Store, id: u64, size: usize) -> usize {
    let fits = |n: usize| {
        let new = BTreeMap::from([(id, Arc::new(vec![0; n]))]);
        park_size::check(st, &new).is_ok() && buffers::check(st, &new).is_ok()
    };
    let (mut fine, mut over) = (size, size + (4 << 20));
    while over - fine > 256 {
        let n = fine + (over - fine) / 2;
        if fits(n) {
            fine = n;
        } else {
            over = n;
        }
    }
    fine
}

/// What a bank is for, and who moves with it.
pub fn about(st: &Store, key: &str) -> Result<About> {
    let p = Place::find(st, key)?;
    let copies = copies_of(st, p.entry)?;
    let same = |id: u64| id == p.entry.id || copies.contains(&id);
    let none = BTreeMap::new();
    let files = Files::new(st, &none)?;
    let mut kinds = BTreeSet::new();
    let mut characters = Vec::new();
    for (slot, name) in (0..SLOTS).zip(SLOT_NAMES) {
        let own = (2..TRACKS).filter(|&t| files.disc_at_rates(slot, t).any(same));
        let before = own.map(|t| kinds.insert(t)).count();
        if before > 0 {
            characters.push(name);
        }
    }
    let used = kinds.iter().map(|&t| KINDS[t].0);
    let why = refusal(st, &p);
    let size = st.data(p.entry)?.len();
    let is_characters = why.is_none() && !kinds.is_empty();
    Ok(About {
        why,
        entry: p.entry.id,
        copies,
        used: used.filter(|n| !n.is_empty()).collect(),
        waits: kinds.iter().find_map(|&t| KINDS[t].1),
        characters,
        other_rate: twins::at_50hz(&st.entries).find_map(|(at_60, at_50)| {
            let (hz, other) = match p.entry.id {
                id if id == at_60 => (60, at_50),
                id if id == at_50 => (50, at_60),
                _ => return None,
            };
            Some(OtherRate { hz, other })
        }),
        size,
        largest: is_characters.then(|| largest(st, p.entry.id, size)),
    })
}

/// One channel of an animation: a node's rotation, translation or scale.
struct Channel {
    times: Vec<f64>,
    values: Vec<[f64; 4]>,
    how: Interpolation,
    turns: bool,
}

impl Channel {
    /// The value at a time in seconds, as glTF works it out.
    fn at(&self, time: f64) -> [f64; 4] {
        // the times in the file are rounded, which shows next to a big jump
        let i = self
            .times
            .partition_point(|&t| t <= time + 0.001 / FRAME_RATE);
        let cubic = self.how == Interpolation::CubicSpline;
        let key = |i: usize| self.values[if cubic { 3 * i + 1 } else { i }];
        if i == 0 {
            return key(0);
        }
        if i == self.times.len() || self.how == Interpolation::Step {
            return key(i - 1);
        }
        let (a, b, span) = (key(i - 1), key(i), self.times[i] - self.times[i - 1]);
        let t = ((time - self.times[i - 1]) / span).max(0.0);
        let t = if t * span * FRAME_RATE < 0.001 {
            0.0
        } else {
            t
        };
        if cubic {
            let (out, into) = (self.values[3 * i - 1], self.values[3 * i]);
            let (t2, t3) = (t * t, t * t * t);
            return std::array::from_fn(|k| {
                (2.0 * t3 - 3.0 * t2 + 1.0) * a[k]
                    + (t3 - 2.0 * t2 + t) * span * out[k]
                    + (3.0 * t2 - 2.0 * t3) * b[k]
                    + (t3 - t2) * span * into[k]
            });
        }
        if self.turns {
            let dot: f64 = a.iter().zip(b).map(|(x, y)| x * y).sum();
            let b = if dot < 0.0 { b.map(|v| -v) } else { b };
            let narrow = |v: [f64; 4]| v.map(|x| x as f32);
            return slerp(narrow(a), narrow(b), t as f32).map(f64::from);
        }
        std::array::from_fn(|k| a[k] + (b[k] - a[k]) * t)
    }
}

/// A node as the file has it: where it is without an animation, and what moves it.
struct Moving {
    rest: Key,
    channels: [Option<Channel>; 3],
}

impl Moving {
    fn at(&self, seconds: f64, frame: f64) -> Key {
        let [turn, trans, scale] = &self.channels;
        let three = |c: &Option<Channel>, rest: Option<[f64; 3]>| match c {
            Some(c) => {
                let [x, y, z, _] = c.at(seconds);
                Some([x, y, z])
            }
            None => rest,
        };
        Key {
            time: frame,
            quat: match turn {
                Some(c) => Some(unit(c.at(seconds))),
                None => self.rest.quat,
            },
            trans: three(trans, self.rest.trans),
            scale: three(scale, self.rest.scale),
        }
    }

    fn mode(&self, part: usize) -> Mode {
        match &self.channels[part] {
            Some(c) if c.how == Interpolation::Step => Mode::Hold,
            _ => Mode::Linear,
        }
    }

    fn animated(&self) -> bool {
        self.channels.iter().any(Option::is_some)
    }
}

fn unit(q: [f64; 4]) -> [f64; 4] {
    let n = q.iter().map(|v| v * v).sum::<f64>().sqrt();
    if n > 0.0 {
        q.map(|v| v / n)
    } else {
        [0.0, 0.0, 0.0, 1.0]
    }
}

/// An animation of the file.
struct Clip {
    /// all nodes, by name
    nodes: BTreeMap<String, Moving>,
    /// seconds
    start: f64,
    end: f64,
}

impl Clip {
    fn pose(&self, node: &Moving, frame: f64) -> Key {
        node.at(self.start + frame / FRAME_RATE, frame)
    }
}

/// A name without the bank's label, and without the number that Blender adds to a second one.
fn short(name: &str) -> &str {
    let name = name.rsplit(" / ").next().unwrap_or(name);
    match name.rsplit_once('.') {
        Some((n, d)) if d.len() == 3 && d.bytes().all(|b| b.is_ascii_digit()) => n,
        _ => name,
    }
}

fn list<T: AsRef<str>>(names: &[T]) -> String {
    let some: Vec<&str> = names.iter().take(8).map(AsRef::as_ref).collect();
    let mut out = some.join(", ");
    if names.len() > 8 {
        out += &format!(" and {} more", names.len() - 8);
    }
    out
}

/// Finds the file's animation called `name`. The second is a note about the choice.
fn pick<'a>(
    file: &'a gltf::Gltf,
    full: &str,
    name: &str,
) -> Result<(gltf::Animation<'a>, Option<String>)> {
    let called = |a: &gltf::Animation| a.name().unwrap_or_default().to_string();
    let all: Vec<_> = file.animations().collect();
    ensure!(
        !all.is_empty(),
        "the file has no animations. In Blender's export settings, tick Animation"
    );
    let like: Vec<_> = all.iter().filter(|a| short(&called(a)) == name).collect();
    let exact = like.iter().find(|a| called(a) == full);
    if let Some(&a) = exact.or(like.first()) {
        let names: Vec<String> = like.iter().map(|a| called(a)).collect();
        let note = (like.len() > 1).then(|| {
            format!(
                "The file has {} animations with this name: {}. The one used is {}.",
                like.len(),
                list(&names),
                called(a)
            )
        });
        return Ok((a.clone(), note));
    }
    if let [only] = all.as_slice() {
        let note = match called(only).as_str() {
            "" => "The file's only animation was used.".into(),
            n => format!("The file's only animation was used, {n}."),
        };
        return Ok((only.clone(), Some(note)));
    }
    let names: Vec<String> = all.iter().map(called).collect();
    bail!(
        "the file has no animation called {name}, so it isn't clear which one to use. Give it \
         that name, or export only one. The file has: {}",
        list(&names)
    )
}

fn clip(file: &gltf::Gltf, a: &gltf::Animation) -> Result<Clip> {
    let bin = file.blob.as_deref().unwrap_or_default();
    let mut nodes = BTreeMap::new();
    let mut index = HashMap::new();
    for n in file.nodes() {
        let (trans, quat, scale) = n.transform().decomposed();
        let name = n.name().unwrap_or_default().to_string();
        index.insert(n.index(), name.clone());
        nodes.entry(name).or_insert(Moving {
            rest: Key {
                time: 0.0,
                quat: Some(unit(quat.map(f64::from))),
                trans: Some(trans.map(f64::from)),
                scale: Some(scale.map(f64::from)),
            },
            channels: [None, None, None],
        });
    }
    let (mut start, mut end) = (f64::MAX, 0.0f64);
    for c in a.channels() {
        let r = c.reader(|_| Some(bin));
        let times: Option<Vec<f64>> = r.read_inputs().map(|t| t.map(f64::from).collect());
        let four = |v: [f32; 3]| [v[0], v[1], v[2], 0.0].map(f64::from);
        let (part, values): (usize, Vec<[f64; 4]>) = match r.read_outputs() {
            Some(ReadOutputs::Rotations(q)) => {
                (0, q.into_f32().map(|q| q.map(f64::from)).collect())
            }
            Some(ReadOutputs::Translations(v)) => (1, v.map(four).collect()),
            Some(ReadOutputs::Scales(v)) => (2, v.map(four).collect()),
            // the game keeps expressions and grips in other files
            _ => continue,
        };
        let times = times.unwrap_or_default();
        let how = c.sampler().interpolation();
        let each = if how == Interpolation::CubicSpline {
            3
        } else {
            1
        };
        let mut numbers = times.iter().chain(values.iter().flatten());
        ensure!(
            !times.is_empty()
                && values.len() == each * times.len()
                && times.is_sorted_by(|a, b| a < b)
                && numbers.all(|v| v.is_finite()),
            "the file has an animation that can't be read"
        );
        start = start.min(times[0]);
        end = end.max(times[times.len() - 1]);
        let name = &index[&c.target().node().index()];
        if let Some(n) = nodes.get_mut(name) {
            n.channels[part] = Some(Channel {
                times,
                values,
                how,
                turns: part == 0,
            });
        }
    }
    ensure!(start <= end, "the animation in the file moves nothing");
    Ok(Clip { nodes, start, end })
}

/// The frame rate that the clip was made at, when its keys show that it isn't the game's.
fn other_rate(c: &Clip) -> Option<&'static str> {
    let channels = c.nodes.values().flat_map(|n| n.channels.iter().flatten());
    let times: Vec<f64> = channels.flat_map(|c| c.times.iter().copied()).collect();
    let on = |rate: f64| {
        [0.0, c.start].iter().any(|from| {
            let mut all = times.iter().map(|t| (t - from) * rate);
            all.all(|f| (f - f.round()).abs() < ON_FRAME)
        })
    };
    // half frames are the game's own too
    if on(2.0 * FRAME_RATE) {
        return None;
    }
    OTHER_RATES.iter().find(|r| on(r.0)).map(|r| r.1)
}

/// How much larger the file has the bone above, and the bone itself, than the game.
type Sizes = ([f64; 3], [f64; 3]);

/// Refuses a skeleton whose bones hang together or lie at rest in another way. Blender's bones
/// have no size of their own, so its files have some of the game's in another size. The answer
/// has that for each bone.
fn same_skeleton(file: &gltf::Gltf, order: &[&Bone], names: &[String]) -> Result<Vec<Sizes>> {
    let number: HashMap<&str, usize> = names.iter().map(String::as_str).zip(0..).collect();
    let at: HashMap<u32, usize> = order.iter().map(|b| b.offset).zip(0..).collect();
    let parent = |b: usize| {
        let b = order[b];
        let up = (b.inherit && b.parent != 0).then(|| at.get(&b.parent).copied());
        up.flatten()
    };
    let mut above: HashMap<usize, usize> = HashMap::new();
    for n in file.nodes() {
        above.extend(n.children().map(|c| (c.index(), n.index())));
    }
    let nodes: Vec<Option<usize>> = file
        .nodes()
        .map(|n| number.get(n.name().unwrap_or_default()).copied())
        .collect();
    let mut found = vec![false; order.len()];
    for n in 0..nodes.len() {
        let Some(b) = nodes[n] else { continue };
        found[b] = true;
        let up = std::iter::successors(above.get(&n), |i| above.get(i));
        let up = up.take(nodes.len()).find_map(|&i| nodes[i]);
        let name = |b: Option<usize>| b.map_or("no bone", |b| names[b].as_str());
        ensure!(
            up == parent(b),
            "in the file, {} hangs from {}, and in the game from {}. Keep the skeleton as it was",
            names[b],
            name(up),
            name(parent(b))
        );
    }
    let missing = found.iter().zip(names).filter(|(f, _)| !**f);
    let missing: Vec<&String> = missing.map(|(_, n)| n).collect();
    if missing.len() == names.len() {
        bail!(
            "the file has none of this model's bones. Start from the model's own download, and \
             keep the names of the bones"
        );
    }
    ensure!(
        missing.is_empty(),
        "the file has no {}. Keep all the bones, and their names",
        list(&missing)
    );

    let mut sizes = vec![[1.0; 3]; order.len()];
    let bin = file.blob.as_deref().unwrap_or_default();
    for s in file.skins() {
        let Some(all) = s.reader(|_| Some(bin)).read_inverse_bind_matrices() else {
            continue;
        };
        // each bone at rest in the file, in the space of the mesh, which can be turned
        let joints = s.joints().zip(all.map(glb::matrix));
        let rest: BTreeMap<usize, Mat4> = joints
            .filter(|(_, to_bone)| !flat(to_bone))
            .filter_map(|(j, to_bone)| Some((nodes[j.index()]?, invert(&to_bone))))
            .filter(|(b, _)| order[*b].world.is_some_and(|w| !flat(&w)))
            .collect();
        let world = |b: usize| order[b].world.unwrap_or(IDENTITY);
        for (&b, file) in &rest {
            let (here, was) = (columns(file), columns(&world(b)));
            sizes[b] = [0, 1, 2].map(|k| here[k] / was[k]);
        }
        for (&b, file) in &rest {
            let Some((p, up)) = parent(b).and_then(|p| Some((p, rest.get(&p)?))) else {
                continue;
            };
            let here = mul(&invert(up), file);
            let was = mul(&invert(&world(p)), &world(b));
            let same = (0..3).all(|r| {
                (0..4).all(|c| {
                    let own = if c < 3 { sizes[b][c] } else { 1.0 };
                    (here[r][c] * sizes[p][r] / own - was[r][c]).abs() < 0.02
                })
            });
            ensure!(
                same,
                "{} is not at rest where the game has it. Change the pose in Pose Mode, and leave \
                 the bones as they are in Edit Mode",
                names[b]
            );
        }
    }
    Ok((0..order.len())
        .map(|b| (parent(b).map_or([1.0; 3], |p| sizes[p]), sizes[b]))
        .collect())
}

/// How long a matrix makes each axis.
fn columns(m: &Mat4) -> [f64; 3] {
    [0, 1, 2].map(|c| (0..3).map(|r| m[r][c] * m[r][c]).sum::<f64>().sqrt())
}

/// Whether a matrix has shrunk something to nothing.
fn flat(m: &Mat4) -> bool {
    columns(m).iter().any(|&s| s < 1e-4)
}

/// The largest distance between two moves over all `frames`, in `anim_curve`'s limits.
fn most(frames: &[f64], a: impl Fn(f64) -> Key, b: impl Fn(f64) -> Key) -> f64 {
    let all = frames.iter().map(|&f| apart(&a(f), &b(f)));
    all.fold(0.0, f64::max)
}

/// One of the model's bones as the file moves it, in the game's sizes.
struct Limb<'a> {
    clip: &'a Clip,
    node: &'a Moving,
    rest: Key,
    sizes: Sizes,
}

impl Limb<'_> {
    /// `grows` when the game's own animation has a size for the bone.
    fn new<'a>(
        clip: &'a Clip,
        node: &'a Moving,
        bone: &Bone,
        mut sizes: Sizes,
        grows: bool,
        frames: &[f64],
    ) -> Limb<'a> {
        let rest = Key {
            time: 0.0,
            quat: Some(unit(bone.quat)),
            trans: Some(bone.trans),
            scale: Some(bone.scale),
        };
        // Blender leaves the bones as they came in for the first animation, so one that has a size
        // in the game's file but no keys for it still has that size, and not its own
        let size = |f: f64| only(&clip.pose(node, f), [false, false, true]);
        if !grows && most(frames, size, |_| rest.clone()) <= SAME {
            sizes.1 = sizes.0;
        }
        Limb {
            clip,
            node,
            rest,
            sizes,
        }
    }

    fn at(&self, frame: f64) -> Key {
        let (up, own) = self.sizes;
        let k = self.clip.pose(self.node, frame);
        Key {
            trans: k.trans.map(|v| [0, 1, 2].map(|i| v[i] * up[i])),
            scale: k.scale.map(|v| [0, 1, 2].map(|i| v[i] * up[i] / own[i])),
            ..k
        }
    }

    /// Whether it moves as a track has it.
    fn like(&self, track: Option<&Track>, frames: &[f64]) -> bool {
        most(frames, |f| self.at(f), |f| posed(track, &self.rest, f)) <= SAME
    }
}

/// The pose that a track gives a bone. What it doesn't move stays at rest.
fn posed(track: Option<&Track>, rest: &Key, frame: f64) -> Key {
    let k = track.and_then(|t| t.at(frame.min(t.duration)));
    let k = k.unwrap_or_else(|| rest.clone());
    Key {
        time: frame,
        quat: k.quat.or(rest.quat),
        trans: k.trans.or(rest.trans),
        scale: k.scale.or(rest.scale),
    }
}

fn only(k: &Key, parts: [bool; 3]) -> Key {
    Key {
        time: k.time,
        quat: k.quat.filter(|_| parts[0]),
        trans: k.trans.filter(|_| parts[1]),
        scale: k.scale.filter(|_| parts[2]),
    }
}

fn frames_text(n: f64) -> String {
    let n = (n * 10.0).round() / 10.0;
    format!("{n} frame{}", if n == 1.0 { "" } else { "s" })
}

/// The number of a sequence that the export calls `name`, and what it is called without the
/// bank's label.
fn numbered(label: &str, sequences: &[Sequence], name: &str) -> Result<(usize, String)> {
    let names = unique_names(sequences);
    let whole = |n: &String| *n == name || format!("{label} / {n}") == name;
    let i = names.iter().position(whole);
    let i = i.with_context(|| format!("this file has no animation called {name}"))?;
    Ok((i, names[i].clone()))
}

/// The clip's length in frames, on a frame or half of one if it is that close.
fn whole_length(c: &Clip) -> Result<f64> {
    let exact = (c.end - c.start) * FRAME_RATE;
    let half = (2.0 * exact).round() / 2.0;
    let length = if (exact - half).abs() < ON_FRAME {
        half
    } else {
        exact
    };
    ensure!(length > 0.0, "the animation in the file has only one frame");
    Ok(length)
}

/// The clip's length in frames, and what to say about it. `first` is the original's.
fn length(
    c: &Clip,
    was: f64,
    first: Option<f64>,
    other: bool,
    notes: &mut Vec<String>,
) -> Result<f64> {
    let length = whole_length(c)?;
    if (length - was).abs() <= ON_FRAME {
        return Ok(length);
    }
    let back = first.is_some_and(|f| (length - f).abs() <= ON_FRAME);
    let sizes = format!(
        "The new animation is {} long, and the one it replaces is {}.",
        frames_text(length),
        frames_text(was)
    );
    let rates = [0.8, 25.0 / 30.0, 1.25, 1.2, 2.0, 0.5];
    let rate = rates.iter().any(|r| (length / was / r - 1.0).abs() < 0.02);
    if back {
        notes.push(format!("{sizes} That is the original's length."));
        return Ok(length);
    }
    if !other {
        let hint = match rate {
            true => format!(" The frame rate may be the reason. {SET_RATE}."),
            false => String::new(),
        };
        bail!(
            "the length would change. {sizes}{hint} To use this length anyway, tick the box for \
             another length"
        );
    }
    notes.push(sizes);
    if rate {
        notes.push(format!(
            "If you didn't mean to change the length, the frame rate may be the reason. \
             {SET_RATE}."
        ));
    }
    Ok(length)
}

/// The animations in a glTF file, with their lengths in frames.
pub fn animations_in(file: &[u8]) -> Result<Vec<(String, f64)>> {
    let file = glb::open(file)?;
    let mut out = Vec::new();
    for a in file.animations() {
        // one that moves nothing the game knows is no choice
        if let Ok(c) = clip(&file, &a) {
            let frames = (c.end - c.start) * FRAME_RATE;
            if frames > ON_FRAME {
                out.push((a.name().unwrap_or_default().to_string(), frames));
            }
        }
    }
    ensure!(
        !out.is_empty(),
        "the file has no animations. In Blender's export settings, tick Animation"
    );
    Ok(out)
}

/// Every frame of a clip, and its end when that is between two.
fn frames_of(length: f64) -> Vec<f64> {
    let mut frames: Vec<f64> = (0..=length.floor() as i64).map(|f| f as f64).collect();
    if length.fract() > 0.0 {
        frames.push(length);
    }
    frames
}

/// Refuses a clip that moves something the model doesn't have.
fn check_moved(clip: &Clip, names: &[String], frames: &[f64]) -> Result<()> {
    let known: HashSet<&str> = names.iter().map(String::as_str).collect();
    let odd = clip.nodes.iter().filter(|(name, m)| {
        !known.contains(name.as_str())
            && m.animated()
            && most(frames, |f| clip.pose(m, f), |_| m.rest.clone()) > SAME
    });
    let odd: Vec<&String> = odd.map(|(n, _)| n).collect();
    ensure!(
        odd.is_empty(),
        "the animation moves {}, which the game has no bone for. Move only the bones that the \
         model came with",
        list(&odd)
    );
    Ok(())
}

/// An animation file with only the animation `ask.name` of the glTF file, for the skeleton of a
/// model in `e`. `ask.bank` is one of the game's files for that model.
pub fn new_bank(st: &Store, e: &Entry, ask: &Ask, file: &[u8]) -> Result<Imported> {
    let place = Place::find(st, ask.bank)?;
    let like = place.read(st, place.entry)?;
    let bones = st.actor_for(e, ask.model)?;
    let bones = bones.context("this model has no skeleton")?;
    let order = bone_order(&bones);
    let names = bone_names(&order);
    let (_, bank) = st
        .bank(ask.bank)?
        .context("this is not an animation file")?;

    let file = glb::open(file)?;
    let picked = file.animations().find(|a| a.name() == Some(ask.name));
    let picked = picked.or_else(|| file.animations().next().filter(|_| ask.name.is_empty()));
    let picked = picked.with_context(|| format!("the file has no animation {}", ask.name))?;
    let clip = clip(&file, &picked)?;
    if let Some(rate) = other_rate(&clip) {
        bail!(
            "this file was made at {rate} frames a second, so its poses fall between the game's \
             frames. {SET_RATE}"
        );
    }
    let sizes = same_skeleton(&file, &order, &names)?;
    let length = whole_length(&clip)?;
    let frames = frames_of(length);
    check_moved(&clip, &names, &frames)?;

    let all = || bank.sequences.iter().flat_map(|s| &s.tracks);
    let mut tracks = Vec::new();
    let mut limbs: Vec<(u16, Limb)> = Vec::new();
    let (mut sized, mut moving) = (Vec::new(), 0);
    let mut done = HashSet::new();
    for first in &order {
        if !done.insert(first.id) {
            continue;
        }
        // the game moves all the bones with a number together
        let grows =
            all().any(|t| t.bone == first.id && t.keys.first().is_some_and(|k| k.scale.is_some()));
        let mut own = None;
        for (b, bone) in order.iter().enumerate().filter(|(_, b)| b.id == first.id) {
            let node = clip.nodes.get(&names[b]);
            let node = node.with_context(|| format!("the file has no {}", names[b]))?;
            let limb = Limb::new(&clip, node, bone, sizes[b], grows, &frames);
            let moves = !limb.like(None, &frames);
            if own.is_none() || moves {
                own = Some((limb, moves, &names[b]));
            }
            if moves {
                break;
            }
        }
        let Some((limb, moves, name)) = own else {
            continue;
        };
        moving += usize::from(moves);
        let leaves = |i: usize| {
            let one = [0, 1, 2].map(|k| k == i);
            let rest = |_: f64| only(&limb.rest, one);
            most(&frames, |f| only(&limb.at(f), one), rest) > SAME
        };
        if leaves(2) && !grows {
            sized.push(name);
            continue;
        }
        // a bone that the game's animations place needs a place in this one too, or it would stay
        // where the last animation left it
        let placed =
            all().any(|t| t.bone == first.id && t.keys.first().is_some_and(|k| k.trans.is_some()));
        let parts = [true, placed || leaves(1), grows];
        let mut t = Track {
            bone: first.id,
            keys: frames.iter().map(|&f| only(&limb.at(f), parts)).collect(),
            duration: length,
            quat_mode: limb.node.mode(0),
            trans_mode: limb.node.mode(1),
            scale_mode: limb.node.mode(2),
            curves: Vec::new(),
        };
        fewer_keys(&mut t);
        let mut stored = like.sequences.iter().flat_map(|s| &s.tracks);
        let stored = stored.find(|r| r.bone == first.id);
        let any = like.sequences.iter().flat_map(|s| &s.tracks).next();
        tracks.push(RawTrack::new(&t, stored.or(any))?);
        limbs.push((first.id, limb));
    }
    ensure!(
        sized.is_empty(),
        "the animation changes the size of {}, which the game's animations don't do there. Leave \
         the scale of those bones as it was",
        list(&sized)
    );
    ensure!(
        moving > 0,
        "the animation in the file moves none of this model's bones"
    );
    // an export has all of the game's animations in it
    let same = bank.sequences.iter().find(|s| {
        let long = s.tracks.iter().map(|t| t.duration).fold(0.0, f64::max);
        let track = |id: u16| s.tracks.iter().find(|t| t.bone == id);
        (long - length).abs() <= ON_FRAME && limbs.iter().all(|(id, l)| l.like(track(*id), &frames))
    });
    if let Some(s) = same {
        bail!(
            "this is the game's own animation {}, which a mod shouldn't hold. Pick one that you \
             made or changed",
            s.name
        );
    }
    let name = short(ask.name).to_string();
    Ok(Imported {
        id: e.id,
        data: like.with_only(&name, tracks).write()?,
        name,
        bones: moving,
        length,
        notes: Vec::new(),
    })
}

/// The entry's file, with the animation asked for made from the glTF file `file`. `e` is the
/// file with the model.
pub fn import(st: &Store, e: &Entry, ask: &Ask, file: &[u8]) -> Result<Imported> {
    let place = Place::find(st, ask.bank)?;
    if let Some(why) = refusal(st, &place) {
        bail!(why);
    }
    let bones = st.actor_for(e, ask.model)?;
    let bones = bones.context("this model has no skeleton")?;
    let order = bone_order(&bones);
    let names = bone_names(&order);
    let (label, bank) = st
        .bank(ask.bank)?
        .context("this is not an animation file")?;
    let (n, name) = numbered(&label, &bank.sequences, ask.name)?;

    // an animation moves all the bones with a number
    let mut moved: HashMap<u16, Vec<usize>> = HashMap::new();
    for (i, b) in order.iter().enumerate() {
        moved.entry(b.id).or_default().push(i);
    }
    // a file can have tracks for bones that this model lacks, and they can be longer
    let own = |b: &crate::anim::Bank| {
        let own = b.sequences[n].tracks.iter();
        let own = own.filter(|t| moved.contains_key(&t.bone));
        own.map(|t| t.duration).fold(0.0, f64::max)
    };
    let was = own(&bank);
    ensure!(
        was > 0.0,
        "{name} moves none of this model's bones. Open a model that it moves"
    );

    let file = glb::open(file)?;
    let (picked, note) = pick(&file, ask.name, &name)?;
    let mut notes: Vec<String> = note.into_iter().collect();
    let clip = clip(&file, &picked)?;
    if let Some(rate) = other_rate(&clip) {
        bail!(
            "this file was made at {rate} frames a second, so its poses fall between the game's \
             frames. {SET_RATE}"
        );
    }
    let sizes = same_skeleton(&file, &order, &names)?;

    let mut raw = place.read(st, place.entry)?;
    // the original too, so that a bone that goes back to it gets its own keys back
    let first = st.as_it_was(place.entry)?;
    let original = (first.id != place.entry.id)
        .then(|| place.read(st, &first).ok())
        .flatten()
        .filter(|b| b.sequences.len() == raw.sequences.len());
    let original = match &original {
        Some(b) => parse_bank(&b.write()?, 0).map(|read| (b, read)),
        None => None,
    };

    let at_first = original.as_ref().map(|(_, b)| own(b));
    let length = length(&clip, was, at_first, ask.other_length, &mut notes)?;
    let frames = frames_of(length);
    check_moved(&clip, &names, &frames)?;

    let old = &bank.sequences[n].tracks;
    let old_raw = std::mem::take(&mut raw.sequences[n].tracks);
    let same_length = |t: &Track| (t.duration - length).abs() < ON_FRAME;
    let mut tracks: Vec<RawTrack> = Vec::new();
    let mut changed = 0;
    let (mut sized, mut lost) = (Vec::new(), Vec::new());
    let mut done = HashSet::new();
    let ids = old.iter().map(|t| t.bone);
    let ids: Vec<u16> = ids.chain(order.iter().map(|b| b.id)).collect();
    for id in ids {
        if !done.insert(id) {
            continue;
        }
        let track = old.iter().find(|t| t.bone == id);
        let stored = old_raw.iter().find(|t| t.bone == id);
        let Some(own) = moved.get(&id) else {
            // another model's bone, which this file can't say anything about
            tracks.extend(stored.cloned());
            continue;
        };
        let grows = track.is_some_and(|t| t.keys.first().is_some_and(|k| k.scale.is_some()));
        let limbs = own.iter().map(|&b| {
            let node = clip.nodes.get(&names[b]);
            let node = node.with_context(|| format!("the file has no {}", names[b]))?;
            Ok(Limb::new(&clip, node, order[b], sizes[b], grows, &frames))
        });
        let limbs = limbs.collect::<Result<Vec<_>>>()?;
        let differs = limbs.iter().position(|l| !l.like(track, &frames));
        let (as_before, first) = (differs.is_none(), differs.unwrap_or(0));
        let (limb, b) = (&limbs[first], own[first]);
        if !as_before {
            changed += 1;
            if !limb.node.animated() {
                lost.push(&names[b]);
            }
            let others: Vec<&String> = own.iter().map(|&o| &names[o]).collect();
            if others.len() > 1 {
                notes.push(format!(
                    "The game moves {} together, so all of them move as {} does in the file.",
                    list(&others),
                    names[b]
                ));
            }
        } else if track.is_none() {
            continue;
        }
        let before = original.as_ref().and_then(|(b, read)| {
            let t = read.sequences[n].tracks.iter().find(|t| t.bone == id)?;
            let r = b.sequences[n].tracks.iter().find(|t| t.bone == id)?;
            Some((t, r))
        });
        let before = before.filter(|(t, _)| same_length(t) && limb.like(Some(t), &frames));
        let kept = track.zip(stored);
        let kept = kept.filter(|(t, _)| as_before && same_length(t));
        if let Some((_, r)) = before.or(kept) {
            tracks.push(r.clone());
            continue;
        }

        // only what the track had, and what now leaves the rest pose
        let first = track.and_then(|t| t.keys.first());
        let had = [
            first.is_some_and(|k| k.quat.is_some()),
            first.is_some_and(|k| k.trans.is_some()),
            first.is_some_and(|k| k.scale.is_some()),
        ];
        let mut parts = [false; 3];
        for i in 0..3 {
            let one = [0, 1, 2].map(|k| k == i);
            let leaves = || {
                most(
                    &frames,
                    |f| only(&limb.at(f), one),
                    |_| only(&limb.rest, one),
                ) > SAME
            };
            parts[i] = had[i] || leaves();
        }
        if parts[2] && !had[2] {
            sized.push(&names[b]);
            continue;
        }
        let mut t = Track {
            bone: id,
            keys: frames.iter().map(|&f| only(&limb.at(f), parts)).collect(),
            duration: length,
            quat_mode: limb.node.mode(0),
            trans_mode: limb.node.mode(1),
            scale_mode: limb.node.mode(2),
            curves: Vec::new(),
        };
        fewer_keys(&mut t);
        tracks.push(RawTrack::new(&t, stored.or(old_raw.first()))?);
    }
    ensure!(
        sized.is_empty(),
        "the animation changes the size of {}, which the game's animation doesn't do there. Leave \
         the scale of those bones as it was",
        list(&sized)
    );
    if changed == 0 && (length - was).abs() <= ON_FRAME {
        let notes: String = notes.iter().map(|n| format!(" {n}")).collect();
        bail!("{name} moves in this file just as it does now, so nothing was changed.{notes}");
    }
    if !lost.is_empty() {
        let who = if lost.len() == 1 {
            "it stays"
        } else {
            "they stay"
        };
        let lost = list(&lost);
        notes.push(format!(
            "The file has no keys for {lost}, so {who} at rest."
        ));
    }

    raw.sequences[n].tracks = tracks;
    let new = raw.write()?;
    let data = match &place.section {
        None => new,
        Some(s) => {
            let (data, info) = (st.data(place.entry)?, st.info(place.entry)?);
            rebuild_container(&data, &info.sections, &HashMap::from([(s.index, new)]))?
        }
    };
    Ok(Imported {
        id: place.entry.id,
        data,
        name,
        bones: changed,
        length,
        notes,
    })
}
