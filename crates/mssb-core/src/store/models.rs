//! Store methods for models, rigs, banks, parts, glTF/COLLADA export and
//! scenes (the matching parts of zzzzdat/store.py).
//!
//! Python returns dicts for most of these; the ones that reach the UI as JSON
//! are structs here with the same keys in the same order. Where a Python dict
//! has a key only sometimes (a bank's `model`), the field is an `Option` that
//! is left out when absent.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{anyhow, Result};
use serde::Serialize;
use serde_json::Value;

use super::{lock, safe_name, BlobCache, Lru, Store};
use crate::anim;
use crate::c3::{self, Bone, Draw, Mesh, Model};
use crate::catalog;
use crate::chars;
use crate::collision;
use crate::dae;
use crate::formats::{span, FileInfo, Section, Texture};
use crate::geo::Palette;
use crate::gltf::{self, Moves, RigBank, Shapes};
use crate::gx;
use crate::handpose::{self, Poses};
use crate::index::Entry;
use crate::morph::{self, Fit, Morph, Target};
use crate::skin::{self, Skin, SkinWeights};
use crate::stadiums;
use crate::twins;

/// A texture as `FileInfo::all_textures` lists it.
type Tex<'a> = (Option<&'a Section>, &'a Texture);
/// The meshes of one part with its file's info and bytes (Python `_part_meshes`).
pub type PartMeshes = (Vec<Mesh>, Arc<FileInfo>, Arc<Vec<u8>>);
/// The output of `export_model`: model, PNGs, composite kinds, skeleton.
pub type Exported = (Model, Pngs, HashMap<usize, String>, Vec<Bone>);

/// Caches owned by this file.
pub(crate) struct Cache {
    /// (entry id, section or -1 for a scene, extra key) -> GLB bytes (Python `_glb`, 8 items).
    pub(crate) glb: BlobCache,
    /// Park number -> its detail (Python `_stadium_cache`).
    pub(crate) stadium: Mutex<HashMap<usize, Arc<stadiums::Detail>>>,
}

impl Default for Cache {
    fn default() -> Self {
        Cache {
            glb: Mutex::new(Lru::new(8)),
            stadium: Mutex::new(HashMap::new()),
        }
    }
}

impl Cache {
    /// Drops everything: a model draws on other files too (animation banks, a colour's
    /// textures, a park's props), so any changed file can be part of any of these.
    pub(crate) fn forget_all(&self) {
        lock(&self.glb).retain(|_| false);
        lock(&self.stadium).clear();
    }
}

/// Options for a rigged or posed export (the `rig`, `bank_keys`, `parts`,
/// `variant` and `pose` arguments of Python's `glb`, `collada` and `collada_zip`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ModelOpts {
    pub rig: bool,
    pub bank_keys: Vec<String>,
    pub parts: String,
    pub variant: Option<usize>,
    pub pose: Option<usize>,
}

/// One GeoPalette section's summary (Python `models`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ModelSummary {
    pub section: usize,
    pub offset: usize,
    pub meshes: Vec<String>,
    pub triangles: usize,
    /// texture indices, ascending
    pub textures: Vec<usize>,
}

/// An animation bank usable with an entry's skeleton (Python `banks`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BankRef {
    pub key: String,
    pub entry: u64,
    pub section: usize,
    pub label: String,
    /// playable sequences; None for a bank that comes from another file
    pub sequences: Option<usize>,
    /// The GeoPalette the bank belongs to. Absent (None) for a bank from another
    /// file; present and null (Some(None)) when no model owns it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<Option<usize>>,
}

/// A colour variant of a character model (Python `variants`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Variant {
    pub slot: usize,
    pub name: &'static str,
    pub entry: u64,
}

/// An attachable part (Python `parts`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Part {
    pub entry: u64,
    pub section: Option<usize>,
    pub name: String,
}

/// The collision triangles of a stadium pack (Python `collision_mesh`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CollisionMesh {
    pub triangles: Vec<[[f64; 3]; 3]>,
    pub tags: Vec<u16>,
    pub names: BTreeMap<u16, String>,
    pub problems: Vec<String>,
}

/// PNG bytes by texture index, in the order Python's dict keeps them (an
/// existing key keeps its place when it is set again).
#[derive(Debug, Clone, Default)]
pub struct Pngs(Vec<(usize, Vec<u8>)>);

impl Pngs {
    fn insert(&mut self, k: usize, v: Vec<u8>) {
        match self.0.iter_mut().find(|(i, _)| *i == k) {
            Some(slot) => slot.1 = v,
            None => self.0.push((k, v)),
        }
    }

    fn update(&mut self, other: Pngs) {
        for (k, v) in other.0 {
            self.insert(k, v);
        }
    }

    fn contains(&self, k: usize) -> bool {
        self.0.iter().any(|(i, _)| *i == k)
    }

    fn max_key(&self) -> Option<usize> {
        self.0.iter().map(|(k, _)| *k).max()
    }

    /// (texture index, PNG bytes), in dict order.
    pub fn iter(&self) -> impl Iterator<Item = (usize, &[u8])> {
        self.0.iter().map(|(k, v)| (*k, v.as_slice()))
    }

    /// The same images as a map, for the glTF and COLLADA writers.
    pub fn to_map(&self) -> HashMap<usize, Vec<u8>> {
        self.0.iter().cloned().collect()
    }
}

/// A Python `list[index]` with negative indexes counted from the end.
fn py_index<T>(xs: &[T], i: i64) -> Option<&T> {
    let n = xs.len() as i64;
    let j = if i < 0 { i + n } else { i };
    if (0..n).contains(&j) {
        xs.get(j as usize)
    } else {
        None
    }
}

/// The first index holding the largest key (Python's `max(xs, key=...)`).
fn first_max_index<T: PartialOrd>(keys: impl Iterator<Item = T>) -> Option<usize> {
    let mut best: Option<(usize, T)> = None;
    for (i, k) in keys.enumerate() {
        match &best {
            Some((_, bk)) if k <= *bk => {}
            _ => best = Some((i, k)),
        }
    }
    best.map(|(i, _)| i)
}

/// The Python slice `data[start:start + len]`, which never fails.
fn py_slice(data: &[u8], start: usize, len: usize) -> &[u8] {
    let a = start.min(data.len());
    let b = start.saturating_add(len).min(data.len());
    &data[a..b]
}

/// The VA of a `dol:.data:` reference: `int(r.split(":")[2].split(" ")[0], 16)`,
/// where `rest` is the text after `dol:.data:`.
fn ref_va(rest: &str) -> Result<u64> {
    let head = rest.split(':').next().unwrap_or("");
    let head = head.split(' ').next().unwrap_or("");
    catalog::parse_hex(head).ok_or_else(|| anyhow!("reference {rest:?} has no hex address"))
}

/// The wrist bone a part hangs from (Python `PART_BONES`).
pub fn part_bone(name: &str) -> Option<u16> {
    match name {
        "L_hand" | "L_glove" | "L_bat" | "L_hand_bat" => Some(19),
        "R_hand" | "R_glove" | "R_bat" | "R_hand_bat" => Some(25),
        _ => None,
    }
}

/// The names a whole-body part set stands for (Python `PART_SETS`).
fn part_set(tok: &str) -> Option<&'static [&'static str]> {
    match tok {
        "hands" => Some(&["L_hand", "R_hand"]),
        "gloves" => Some(&["L_glove", "R_glove"]),
        "bat" => Some(&[
            "L_hand",
            "R_hand",
            "L_bat",
            "R_bat",
            "L_hand_bat",
            "R_hand_bat",
        ]),
        _ => None,
    }
}

/// The part name a table file's label stands for: `L_hand01.gpc` -> `L_hand`.
fn part_label_name(label: &str) -> &str {
    let stem = label.split('.').next().unwrap_or("");
    stem.trim_end_matches(|c: char| c.is_ascii_digit())
        .trim_end_matches('_')
}

/// A mesh built afresh with its textures shifted by `shift`.
fn rebuilt_mesh(mm: &Mesh, shift: usize, name: String, attach: Option<u16>) -> Mesh {
    Mesh {
        name,
        positions: mm.positions.clone(),
        normals: mm.normals.clone(),
        uvs: mm.uvs.clone(),
        uvs1: mm.uvs1.clone(),
        uvs2: mm.uvs2.clone(),
        draws: mm
            .draws
            .iter()
            .map(|d| Draw {
                texture: d.texture.map(|t| t + shift),
                tris: d.tris.clone(),
                tev: d.tev,
                wrap: d.wrap,
                look: d.look,
                picture: d.picture.clone().map(|p| c3::Picture {
                    texture: p.texture + shift,
                    ..p
                }),
                overlay: d.overlay.clone().map(|mut o| {
                    for l in std::iter::once(&mut o.picture).chain(o.mask.as_mut()) {
                        l.texture += shift;
                    }
                    o
                }),
            })
            .collect(),
        tpl_names: mm.tpl_names.clone(),
        attach,
        colors: mm.colors.clone(),
    }
}

/// Decodes the textures in `want` once each (Python `_decode`): PNG and composite kind by index.
fn decode(
    texs: &[Tex<'_>],
    data: &[u8],
    want: &HashSet<usize>,
) -> Result<(Pngs, HashMap<usize, String>)> {
    let mut pngs = Pngs::default();
    let mut modes = HashMap::new();
    for (i, (_sec, t)) in texs.iter().enumerate() {
        if want.contains(&i) {
            let rgba = t.decode_rgba(data)?;
            pngs.insert(i, gx::to_png(t.width, t.height, &rgba)?);
            modes.insert(i, gx::composite_kind(&rgba)?.to_string());
        }
    }
    Ok((pngs, modes))
}

/// The textures `meshes` need: the ones they are drawn with, and the ones laid over those.
fn textures_of(meshes: &[Mesh]) -> HashSet<usize> {
    let draws = || meshes.iter().flat_map(|mm| &mm.draws);
    let over = draws().filter_map(|d| d.overlay.as_ref());
    draws()
        .filter_map(|d| d.texture)
        .chain(over.flat_map(|o| {
            std::iter::once(&o.picture)
                .chain(&o.mask)
                .map(|l| l.texture)
        }))
        .collect()
}

/// Notes which overlay textures have their alpha in their brightness. The textures are numbered
/// from `base` in the draws.
fn grey_overlays(meshes: &mut [Mesh], texs: &[Tex<'_>], base: usize) {
    for d in meshes.iter_mut().flat_map(|mm| &mut mm.draws) {
        let Some(o) = &mut d.overlay else { continue };
        for l in std::iter::once(&mut o.picture).chain(o.mask.as_mut()) {
            let tex = l.texture.checked_sub(base).and_then(|i| texs.get(i));
            l.grey = tex.is_some_and(|(_, t)| is_grey(t.fmt));
        }
    }
}

/// The console reads an intensity texture's brightness as its alpha too.
fn is_grey(fmt: u32) -> bool {
    matches!(fmt, gx::GX_TF_I4 | gx::GX_TF_I8)
}

/// Draws whose first texture is a mask for their second one, a picture on coordinates of its
/// own. A plain model file has one texture for a surface, so the two become one: the picture's
/// colours with the mask as alpha, on the mask's coordinates. A picture that repeats comes out
/// too large that way, so the draw keeps both for a viewer that can use them.
fn masked_layers(
    m: &mut Model,
    texs: &[Tex<'_>],
    data: &[u8],
    pngs: &mut Pngs,
    modes: &mut HashMap<usize, String>,
) -> Result<()> {
    // (mask, picture) -> the texture made of both
    let mut made: HashMap<(usize, usize), usize> = HashMap::new();
    for mm in m.meshes.iter_mut() {
        for d in mm.draws.iter_mut() {
            let (Some(mask), Some(picture)) = (d.texture, d.picture.as_mut()) else {
                continue;
            };
            let key = (mask, picture.texture);
            let (Some((_, mt)), Some((_, pt))) = (texs.get(key.0), texs.get(key.1)) else {
                continue;
            };
            let grey = is_grey(mt.fmt);
            let new = match made.get(&key) {
                Some(&n) => n,
                None => {
                    let alpha = mt.decode_rgba(data)?;
                    let pic = pt.decode_rgba(data)?;
                    let mut out = vec![0u8; alpha.len()];
                    for y in 0..mt.height {
                        let py = y * pt.height / mt.height;
                        for x in 0..mt.width {
                            let o = (y * mt.width + x) * 4;
                            let q = (py * pt.width + x * pt.width / mt.width) * 4;
                            let src = pic.get(q..q + 3).ok_or_else(|| {
                                anyhow!("texture {} is shorter than its size", key.1)
                            })?;
                            out[o..o + 3].copy_from_slice(src);
                            out[o + 3] = alpha[if grey { o } else { o + 3 }];
                        }
                    }
                    if !pngs.contains(key.1) {
                        pngs.insert(key.1, gx::to_png(pt.width, pt.height, &pic)?);
                    }
                    let new = (pngs.max_key().unwrap_or(0) + 1).max(texs.len() + made.len());
                    pngs.insert(new, gx::to_png(mt.width, mt.height, &out)?);
                    modes.insert(new, "alpha".to_string());
                    made.insert(key, new);
                    new
                }
            };
            d.texture = Some(new);
            // every mask in the game is one; a viewer reads the mask from its brightness
            picture.mask = grey.then_some(mask);
        }
    }
    Ok(())
}

/// The formats `extract_models` writes for a format name (Python `MODEL_FORMATS`).
fn model_formats(fmt: &str) -> Vec<&str> {
    match fmt {
        "glb" => vec!["glb"],
        "obj" => vec!["obj"],
        "dae" => vec!["dae"],
        "both" => vec!["glb", "obj"],
        "all" => vec!["glb", "obj", "dae"],
        other => vec![other],
    }
}

/// The .dae and the PNGs it names, in one zip (Python `_dae_zip`).
fn dae_zip(stem: &str, xml: &str, pngs: &Pngs) -> Result<Vec<u8>> {
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut z = zip::ZipWriter::new(&mut buf);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        z.start_file(format!("{stem}.dae"), opts)?;
        z.write_all(xml.as_bytes())?;
        for (i, png) in pngs.iter() {
            z.start_file(format!("{stem}_tex{i}.png"), opts)?;
            z.write_all(png)?;
        }
        z.finish()?;
    }
    Ok(buf.into_inner())
}

/// The PNG names a COLLADA document refers to: `<stem>_tex<n>.png` per texture.
fn tex_names(pngs: &Pngs, stem: &str) -> HashMap<usize, String> {
    pngs.iter()
        .map(|(i, _)| (i, format!("{stem}_tex{i}.png")))
        .collect()
}

impl Store {
    /// Summaries of every parseable GeoPalette section in an entry.
    pub fn models(&self, e: &Entry) -> Result<Vec<ModelSummary>> {
        let fi = self.info(e)?;
        let data = self.data(e)?;
        let mut out = Vec::new();
        for s in &fi.sections {
            if s.kind != "geopalette" {
                continue;
            }
            let Some(m) = c3::parse_geopalette(&data, s.offset)? else {
                continue;
            };
            let tris = m.triangle_count();
            if tris == 0 {
                continue;
            }
            let mut textures: Vec<usize> = m
                .meshes
                .iter()
                .flat_map(|mm| mm.draws.iter().filter_map(|d| d.texture))
                .collect();
            textures.sort_unstable();
            textures.dedup();
            out.push(ModelSummary {
                section: s.index,
                offset: s.offset,
                meshes: m.meshes.iter().map(|mm| mm.name.clone()).collect(),
                triangles: tris,
                textures,
            });
        }
        Ok(out)
    }

    /// The hand-pose vertex sets of a hand container (its 0x40001 section).
    pub fn poses(&self, e: &Entry, section: Option<usize>) -> Result<Option<Poses>> {
        let data = self.data(e)?;
        let fi = self.info(e)?;
        let secs = &fi.sections;
        let geo = secs
            .iter()
            .find(|s| s.kind == "geopalette" && section.is_none_or(|k| s.index == k));
        let ps = secs.iter().find(|s| s.magic == handpose::POSE_VERSION);
        let (Some(geo), Some(ps)) = (geo, ps) else {
            return Ok(None);
        };
        let m = c3::parse_geopalette(&data, geo.offset)?;
        let rest: Option<Vec<[f64; 3]>> = m
            .as_ref()
            .and_then(|m| m.meshes.first())
            .map(|mm| mm.positions.clone());
        let mut hp = handpose::parse_poses(&data, ps.offset, rest.as_deref());
        if let (Some(h), Some(m)) = (hp.as_mut(), m.as_ref()) {
            if let Some(first) = m.meshes.first() {
                h.groups = Some(
                    first
                        .draws
                        .iter()
                        .map(|d| {
                            // Python sorts the set of position indexes of each draw
                            let ids: BTreeSet<usize> =
                                d.tris.iter().flatten().filter_map(|t| t.0).collect();
                            ids.into_iter().collect()
                        })
                        .collect(),
                );
            }
        }
        Ok(hp)
    }

    /// GeoPalette `section` as a model. `pose` swaps in one of the hand's pose
    /// vertex sets; `posed` applies the section's skeleton.
    pub fn model(
        &self,
        e: &Entry,
        section: usize,
        posed: bool,
        pose: Option<usize>,
    ) -> Result<Model> {
        let data = self.data(e)?;
        let fi = self.info(e)?;
        let s = fi
            .sections
            .get(section)
            .ok_or_else(|| anyhow!("section {section} of entry {} does not exist", e.id))?;
        let mut m = c3::parse_geopalette(&data, s.offset)?
            .ok_or_else(|| anyhow!("section {section} of entry {} is not a GeoPalette", e.id))?;
        if let Some(p) = pose {
            if !m.meshes.is_empty() {
                if let Some(hp) = self.poses(e, Some(section))? {
                    if p < hp.count && hp.vertices == m.meshes[0].positions.len() {
                        if let Some(block) = hp.blocks.get(p) {
                            m.meshes[0].positions = block.clone();
                        }
                    }
                }
            }
        }
        if posed {
            if let Some(bones) = self.actor_for(e, section)? {
                if !bones.is_empty() {
                    c3::apply_actor(&mut m, &bones);
                }
            }
        }
        Ok(m)
    }

    /// The skeleton that poses GeoPalette `section`. A pack lists its actors in
    /// the same order as its GeoPalettes (a stadium: the park's, then the sky's),
    /// so the n-th actor goes with the n-th GeoPalette when the counts match;
    /// otherwise the nearest preceding actor, or any actor in the file (the
    /// prototype packs put it after the geometry).
    pub fn actor_for(&self, e: &Entry, section: usize) -> Result<Option<Vec<Bone>>> {
        let data = self.data(e)?;
        let fi = self.info(e)?;
        let secs = &fi.sections;
        let is_act = |s: &Section| {
            (s.magic == c3::ACT_VERSION || s.magic == 0) && c3::is_actor(&data, s.offset)
        };
        let acts: Vec<&Section> = secs.iter().filter(|s| is_act(s)).collect();
        let geos: Vec<&Section> = secs.iter().filter(|s| s.kind == "geopalette").collect();
        let pick: Option<&Section> = if !acts.is_empty()
            && acts.len() == geos.len()
            && geos.iter().any(|g| g.index == section)
        {
            let pos = geos.iter().position(|g| g.index == section);
            pos.and_then(|p| acts.get(p).copied())
        } else {
            let before = &secs[..section.min(secs.len())];
            let mut order: Vec<&Section> = before.iter().rev().collect();
            order.extend(secs.get(section + 1..).unwrap_or(&[]).iter());
            order.into_iter().find(|s| is_act(s))
        };
        Ok(match pick {
            Some(s) => c3::parse_actor(&data, s.offset),
            None => None,
        })
    }

    /// The skeleton of a container: bones of its first ACT section.
    pub fn actor(&self, e: &Entry) -> Result<Option<Vec<Bone>>> {
        let data = self.data(e)?;
        let fi = self.info(e)?;
        for s in &fi.sections {
            if (s.magic == c3::ACT_VERSION || s.magic == 0) && c3::is_actor(&data, s.offset) {
                return Ok(c3::parse_actor(&data, s.offset));
            }
        }
        Ok(None)
    }

    /// The section with the skin of GeoPalette `section`: in a pack of several objects, the one
    /// between this GeoPalette and the next; a file with one model has one skin.
    pub fn skin_section(&self, e: &Entry, section: usize) -> Result<Option<usize>> {
        let data = self.data(e)?;
        let fi = self.info(e)?;
        let secs = &fi.sections;
        let models = secs.iter().filter(|s| s.kind == "geopalette").count();
        let from = if models < 2 { 0 } else { section + 1 };
        let own = secs.get(from..).unwrap_or_default().iter();
        let skin = own
            .take_while(|s| models < 2 || s.kind != "geopalette")
            .find(|s| s.kind == "unknown" && skin::is_skin(&data, s.offset));
        Ok(skin.map(|s| s.index))
    }

    /// The skin of GeoPalette `section`.
    pub fn skin(&self, e: &Entry, section: usize) -> Result<Option<Skin>> {
        let Some(at) = self.skin_section(e, section)? else {
            return Ok(None);
        };
        let s = self.info(e)?.sections[at].clone();
        let data = self.data(e)?;
        Ok(Some(Skin::read(span(&data, s.offset, s.offset + s.size))?))
    }

    /// The section with the shapes of GeoPalette `section`. Files with several models have them in
    /// no fixed order, so there the shapes tell which model they are of: one of them is the model
    /// as it is.
    pub fn morph_section(&self, e: &Entry, section: usize) -> Result<Option<usize>> {
        let data = self.data(e)?;
        let fi = self.info(e)?;
        let all = |f: &dyn Fn(&Section) -> bool| -> Vec<&Section> {
            let mut out: Vec<&Section> = Vec::new();
            for s in fi.sections.iter().filter(|s| f(s)) {
                // some files list a section more than once
                if out.iter().all(|o| o.offset != s.offset) {
                    out.push(s);
                }
            }
            out
        };
        let models = all(&|s| s.kind == "geopalette");
        let shapes = all(&|s| s.kind == "unknown" && morph::is_morph(&data, s.offset));
        if models.len() == 1 || shapes.is_empty() {
            return Ok(shapes.first().map(|s| s.index));
        }
        let bytes = |s: &Section| span(&data, s.offset, s.offset + s.size);
        let mut open: Vec<Option<Morph>> =
            shapes.iter().map(|s| Morph::read(bytes(s)).ok()).collect();
        if open.iter().any(Option::is_none) {
            return Err(anyhow!("shapes of a kind that no known model has"));
        }
        let own = fi.sections[section].offset;
        // the models that are none of the shapes, with those they have points for
        let mut unclear: Vec<(usize, Vec<usize>)> = Vec::new();
        for m in models {
            let p = Palette::read(bytes(m)).ok();
            let fit = |i: &usize| match (&open[*i], &p) {
                (Some(s), Some(p)) => s.fit(p),
                (Some(_), None) => Fit::Maybe,
                _ => Fit::No,
            };
            let found = (0..shapes.len()).find(|i| fit(i) == Fit::Same);
            if let Some(i) = found {
                if m.offset == own {
                    return Ok(Some(shapes[i].index));
                }
                open[i] = None;
            } else {
                let maybe = (0..shapes.len()).filter(|i| fit(i) == Fit::Maybe);
                unclear.push((m.offset, maybe.collect()));
            }
        }
        for (_, maybe) in &mut unclear {
            maybe.retain(|&i| open[i].is_some());
        }
        let mine = unclear.iter().find(|m| m.0 == own).map(|m| &m.1[..]);
        match mine.unwrap_or_default() {
            [] => Ok(None),
            [i] if unclear.iter().filter(|m| m.1.contains(i)).count() == 1 => {
                Ok(Some(shapes[*i].index))
            }
            _ => Err(anyhow!(
                "which of the shapes in this file are its own is not known"
            )),
        }
    }

    /// The shapes of GeoPalette `section`.
    pub fn morph(&self, e: &Entry, section: usize) -> Result<Option<Morph>> {
        let Some(at) = self.morph_section(e, section)? else {
            return Ok(None);
        };
        let s = self.info(e)?.sections[at].clone();
        let data = self.data(e)?;
        Ok(Some(Morph::read(span(&data, s.offset, s.offset + s.size))?))
    }

    /// How the points of the model `m` move, which is GeoPalette `section`.
    fn moves(&self, e: &Entry, section: usize, m: &Model) -> Result<Moves> {
        let mut out = Moves {
            skin: self.skin_weights(e, section)?.unwrap_or_default(),
            ..Moves::default()
        };
        let s = self.info(e)?.sections[section].clone();
        let data = self.data(e)?;
        // the shapes of a few props are of kinds that aren't known
        let (Ok(Some(all)), Ok(p)) = (
            self.morph(e, section),
            Palette::read(span(&data, s.offset, s.offset + s.size)),
        ) else {
            return Ok(out);
        };
        for moved in &all.moved {
            let Target::Points(object) = moved.target else {
                continue;
            };
            let at = usize::from(object);
            let (Some(o), Some(mesh)) = (p.objects.get(at), m.meshes.get(at)) else {
                continue;
            };
            let scale = f64::from(1u32 << (o.positions.format & 0xF));
            let mut shapes = Shapes {
                normals: moved.width == 6,
                ..Shapes::default()
            };
            for &i in moved.values.keys() {
                let i = usize::from(i);
                let (Some(rest), Some(normal)) = (
                    mesh.positions.get(i),
                    mesh.normals
                        .get(i)
                        .or((moved.width == 3).then_some(&[0.0; 3])),
                ) else {
                    continue;
                };
                let offsets = (0..all.shapes).filter_map(|shape| {
                    let v = moved.at(i, shape)?;
                    let from = |k: usize, rest: &[f64; 3]| {
                        std::array::from_fn(|c| match v.get(k + c) {
                            Some(&v) => f64::from(v) / scale - rest[c],
                            None => 0.0,
                        })
                    };
                    Some([from(0, rest), from(3, normal)])
                });
                shapes.points.insert(i, offsets.collect());
            }
            // the first shape nearly always is the model itself
            let still = |v: &Vec<[[f64; 3]; 2]>| v[0].iter().flatten().all(|&v| v == 0.0);
            let first = usize::from(shapes.points.values().all(still));
            shapes.numbers = (first..all.shapes).collect();
            shapes
                .points
                .values_mut()
                .for_each(|v| drop(v.drain(..first)));
            if !shapes.numbers.is_empty() {
                out.shapes.insert(at, shapes);
            }
        }
        Ok(out)
    }

    /// The bone weights of the body mesh in GeoPalette `section`.
    pub fn skin_weights(&self, e: &Entry, section: usize) -> Result<Option<SkinWeights>> {
        Ok(self.skin(e, section)?.map(|s| skin::four(&s.weights())))
    }

    /// Animation banks usable with this entry's skeleton: ANIM sections in the
    /// file itself, then the character's standalone banks (same slot in the DOL
    /// sub-file table).
    pub fn banks(&self, e: &Entry) -> Result<Vec<BankRef>> {
        if e.archive != "ZZZZ.dat" || self.actor(e)?.is_none() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        let data = self.data(e)?;
        let fi = self.info(e)?;
        let secs = &fi.sections;
        let geos: Vec<usize> = secs
            .iter()
            .filter(|s| s.kind == "geopalette")
            .map(|s| s.index)
            .collect();
        let mut bone_ids: HashMap<usize, HashSet<u16>> = HashMap::new();
        for &g in &geos {
            let ids: HashSet<u16> = self
                .actor_for(e, g)?
                .map(|bs| bs.iter().map(|b| b.id).collect())
                .unwrap_or_default();
            bone_ids.insert(g, ids);
        }
        // The GeoPalette a bank belongs to. A prop pack lists each object's banks
        // right after its GeoPalette, so the nearest one before the bank whose
        // skeleton has every bone the bank moves; banks parked at the end of the
        // pack go to the model whose skeleton fits them best.
        let owner = |sec: usize, ids: &HashSet<u16>| -> Option<usize> {
            if geos.len() < 2 {
                return None;
            }
            if !ids.is_empty() {
                for &g in geos.iter().rev().filter(|&&g| g < sec) {
                    if ids.is_subset(&bone_ids[&g]) {
                        return Some(g);
                    }
                }
                let mut best: Option<(usize, (f64, i64))> = None;
                for &g in &geos {
                    let overlap = ids.intersection(&bone_ids[&g]).count();
                    let key = (
                        overlap as f64 / ids.len() as f64,
                        -((g as i64) - (sec as i64)).abs(),
                    );
                    match best {
                        Some((_, bk)) if key <= bk => {}
                        _ => best = Some((g, key)),
                    }
                }
                if let Some((b, _)) = best {
                    if ids.iter().any(|i| bone_ids[&b].contains(i)) {
                        return Some(b);
                    }
                }
            }
            geos.iter().filter(|&&g| g < sec).copied().last()
        };
        for s in secs {
            if s.magic == c3::ACT_VERSION && anim::is_bank(&data, s.offset) {
                let Some(b) = anim::parse_bank(&data, s.offset) else {
                    continue;
                };
                if b.sequences.is_empty() {
                    continue;
                }
                let playable = b.sequences.iter().filter(|q| !anim::is_static(q)).count();
                let ids: HashSet<u16> = b
                    .sequences
                    .iter()
                    .flat_map(|q| q.tracks.iter().map(|t| t.bone))
                    .collect();
                // a prop pack's banks hold one named sequence each (boat, packun_eat01)
                let named: Vec<&str> = b
                    .sequences
                    .iter()
                    .filter(|q| !q.name.is_empty() && !q.name.starts_with("sequence "))
                    .map(|q| q.name.as_str())
                    .collect();
                let label = if b.sequences.len() == 1 && !named.is_empty() {
                    named[0].to_string()
                } else {
                    format!("in this file (section {})", s.index)
                };
                out.push(BankRef {
                    key: format!("{}:{}", e.id, s.index),
                    entry: e.id,
                    section: s.index,
                    label,
                    sequences: Some(playable),
                    model: Some(owner(s.index, &ids)),
                });
            }
        }
        // a mod's own animations, for the models that have all the bones they move
        for x in self.entries.iter().filter(|x| x.kind == "anim") {
            let Some(a) = self.added.get(&x.id) else {
                continue;
            };
            let Some(b) = anim::parse_bank(&self.data(x)?, 0) else {
                continue;
            };
            let tracks = b.sequences.iter().flat_map(|q| &q.tracks);
            let ids: HashSet<u16> = tracks.map(|t| t.bone).collect();
            let all = |g: &&usize| ids.is_subset(&bone_ids[*g]);
            if let Some(&g) = geos.iter().find(all) {
                out.push(BankRef {
                    key: format!("{}:0", x.id),
                    entry: x.id,
                    section: 0,
                    label: format!("added: {}", a.name),
                    sequences: Some(b.sequences.len()),
                    model: (geos.len() > 1).then_some(Some(g)),
                });
            }
        }
        if let Some(slot) = chars::classify_entry(&e.refs)?.and_then(|c| c.slot) {
            for x in &self.entries {
                if x.kind != "anim" || x.archive != "ZZZZ.dat" {
                    continue;
                }
                if let Some(cx) = chars::classify_entry(&x.refs)? {
                    if cx.slot == Some(slot) {
                        out.push(BankRef {
                            key: format!("{}:0", x.id),
                            entry: x.id,
                            section: 0,
                            label: format!(
                                "{} {} (file {})",
                                cx.character.unwrap_or(""),
                                cx.role,
                                x.id
                            ),
                            sequences: None,
                            model: None,
                        });
                    }
                }
            }
        }
        Ok(out)
    }

    /// `keys` without the banks that belong to another model of the same pack.
    pub fn own_banks(&self, e: &Entry, section: usize, keys: &[String]) -> Result<Vec<String>> {
        if keys.is_empty() {
            return Ok(Vec::new());
        }
        let other: HashSet<String> = self
            .banks(e)?
            .into_iter()
            .filter(|b| matches!(b.model, Some(Some(m)) if m != section))
            .map(|b| b.key)
            .collect();
        Ok(keys
            .iter()
            .filter(|k| !other.contains(*k))
            .cloned()
            .collect())
    }

    /// (label, Bank) for a key from `banks`: '<entry>:<section>'.
    pub fn bank(&self, key: &str) -> Result<Option<(String, anim::Bank)>> {
        let (eid, sec) = match key.split_once(':') {
            Some((a, b)) => (a, b),
            None => (key, ""),
        };
        let x = self.get(eid)?;
        let data = self.data(x)?;
        let mut base = 0usize;
        if !sec.is_empty() {
            let n: i64 = sec
                .parse()
                .map_err(|_| anyhow!("invalid literal for int() with base 10: {sec:?}"))?;
            if n != 0 && x.kind == "container" {
                let fi = self.info(x)?;
                base = py_index(&fi.sections, n)
                    .ok_or_else(|| anyhow!("section {n} of entry {} does not exist", x.id))?
                    .offset;
            }
        }
        let Some(mut b) = anim::parse_bank(&data, base) else {
            return Ok(None);
        };
        if base == 0 {
            let load = |e: &Entry| self.data(e).map(|d| (*d).clone());
            if let Some(names) = twins::sequence_names(&load, &self.entries, x) {
                if !names.is_empty() && names.len() == b.sequences.len() {
                    for (s, n) in b.sequences.iter_mut().zip(names) {
                        s.name = n;
                    }
                }
            }
        }
        let c = chars::classify_entry(&x.refs)?;
        let mut label = match &c {
            Some(c) if x.kind == "anim" => c.role.clone(),
            _ if base != 0 => format!("section {sec}"),
            _ => format!("file {}", x.id),
        };
        if base != 0 && b.sequences.len() == 1 {
            // a prop pack's bank is one named sequence: the name says it all
            label = String::new();
        }
        Ok(Some((label, b)))
    }

    /// Colour variants of a character model: slots sharing its body model that
    /// have their own texture set, with the entry holding that set.
    pub fn variants(&self, e: &Entry) -> Result<Vec<Variant>> {
        let Some(c) = chars::classify_entry(&e.refs)? else {
            return Ok(Vec::new());
        };
        let Some(slot) = c.slot else {
            return Ok(Vec::new());
        };
        let body =
            c.role == "model" || c.role == "body model (ARAM)" || c.role.starts_with("body model");
        if !body {
            return Ok(Vec::new());
        }
        let mut sets: HashMap<Option<usize>, u64> = HashMap::new();
        for x in &self.entries {
            if let Some(cx) = chars::classify_entry(&x.refs)? {
                if cx.role == "textures (ARAM)" {
                    sets.insert(cx.slot, x.id);
                }
            }
        }
        let mut out = Vec::new();
        for s in chars::variants_of(slot).unwrap_or_default() {
            if chars::SLOT_TEXTURE_SET.get(s).copied().flatten().is_none() {
                continue;
            }
            if let Some(&entry) = sets.get(&Some(s)) {
                out.push(Variant {
                    slot: s,
                    name: chars::SLOT_NAMES[s],
                    entry,
                });
            }
        }
        Ok(out)
    }

    /// The `parts` request -> {mesh name: in its bat pose}. Accepts the
    /// whole-body sets (hands / gloves / bat) and per-side choices joined by
    /// commas: L_hand, R_glove, L_bat (the left hand holding the bat).
    pub fn part_choices(parts: &str) -> HashMap<String, bool> {
        let mut want = HashMap::new();
        for tok in parts.split(',') {
            let tok = tok.trim();
            if tok.is_empty() {
                continue;
            }
            if let Some(names) = part_set(tok) {
                for n in names {
                    want.insert(n.to_string(), tok == "bat");
                }
            } else if let Some(side) = tok.strip_suffix("_bat") {
                for n in [
                    format!("{side}_hand"),
                    format!("{side}_bat"),
                    format!("{side}_hand_bat"),
                ] {
                    want.insert(n, true);
                }
            } else if part_bone(tok).is_some() {
                want.insert(tok.to_string(), false);
            }
        }
        want
    }

    /// Attachable parts for a character model: hand/glove containers in the same
    /// file, else the slot's items from the master table.
    pub fn parts(&self, e: &Entry) -> Result<Vec<Part>> {
        if e.archive != "ZZZZ.dat" || self.actor(e)?.is_none() {
            return Ok(Vec::new());
        }
        let data = self.data(e)?;
        let fi = self.info(e)?;
        let mut out = Vec::new();
        for s in &fi.sections {
            if s.kind != "geopalette" {
                continue;
            }
            if let Some(m) = c3::parse_geopalette(&data, s.offset)? {
                if !m.meshes.is_empty() && m.meshes.iter().all(|mm| part_bone(&mm.name).is_some()) {
                    out.push(Part {
                        entry: e.id,
                        section: Some(s.index),
                        name: m.meshes[0].name.clone(),
                    });
                }
            }
        }
        let c = chars::classify_entry(&e.refs)?;
        if let (true, Some(slot)) = (out.is_empty(), c.and_then(|c| c.slot)) {
            let base = chars::master_va() + ((chars::ITEMS_BASE + slot * 7) as u64) * 16;
            for x in &self.entries {
                for r in &x.refs {
                    let Some(rest) = r.strip_prefix("dol:.data:") else {
                        continue;
                    };
                    let va = ref_va(rest)?;
                    if base <= va && va < base + 4 * 16 && !x.label.is_empty() {
                        let name = part_label_name(&x.label);
                        if part_bone(name).is_some() {
                            out.push(Part {
                                entry: x.id,
                                section: None,
                                name: name.to_string(),
                            });
                        }
                    }
                }
            }
        }
        Ok(out)
    }

    /// Where GeoPalette `section`'s texture indices start in the file's
    /// `all_textures()` list. Usually 0; a prop pack's objects each have a table
    /// of their own right after them (see store.py texture_base).
    pub fn texture_base(&self, e: &Entry, section: usize) -> Result<usize> {
        let fi = self.info(e)?;
        let secs = &fi.sections;
        let Some(own) = secs.get(section + 1).filter(|s| s.kind == "textures") else {
            return Ok(0);
        };
        let data = self.data(e)?;
        let sec = secs
            .get(section)
            .ok_or_else(|| anyhow!("section {section} of entry {} does not exist", e.id))?;
        let Some(m) = c3::parse_geopalette(&data, sec.offset)? else {
            return Ok(0);
        };
        let mx = m
            .meshes
            .iter()
            .flat_map(|mm| mm.draws.iter().filter_map(|d| d.texture))
            .map(|t| t as i64)
            .fold(-1i64, i64::max);
        if mx >= own.textures.len() as i64 {
            return Ok(0);
        }
        let mut base = fi.textures.len();
        for s in secs {
            if std::ptr::eq(s, own) {
                return Ok(base);
            }
            base += s.textures.len();
        }
        Ok(0)
    }

    /// The body model pack whose texture set a textureless equipment file (a
    /// slot's hand or glove) draws with.
    pub fn texture_donor(&self, e: &Entry) -> Result<Option<&Entry>> {
        let Some(c) = chars::classify_entry(&e.refs)? else {
            return Ok(None);
        };
        let Some(slot) = c.slot else {
            return Ok(None);
        };
        if c.table != "master" && c.table != "hands" {
            return Ok(None);
        }
        let want = chars::subfiles_va() + (slot * chars::TRACKS) as u64 * 16;
        for x in &self.entries {
            for r in &x.refs {
                if let Some(rest) = r.strip_prefix("dol:.data:") {
                    if ref_va(rest)? == want {
                        return Ok(Some(x));
                    }
                }
            }
        }
        Ok(None)
    }

    /// The meshes of one part, with its file's textures and bytes (Python
    /// `_part_meshes`). On the wrist a hand takes its bat pose or its rest pose.
    pub fn part_meshes(&self, part: &Part, bat: bool) -> Result<PartMeshes> {
        let x = self.get(&part.entry.to_string())?;
        let data = self.data(x)?;
        let fi = self.info(x)?;
        let sec = match part.section {
            Some(s) => fi
                .sections
                .get(s)
                .ok_or_else(|| anyhow!("section {s} of entry {} does not exist", x.id))?,
            None => fi
                .sections
                .iter()
                .find(|s| s.kind == "geopalette")
                .ok_or_else(|| anyhow!("entry {} has no GeoPalette", x.id))?,
        };
        let mut m = c3::parse_geopalette(&data, sec.offset)?;
        let has_mesh = m.as_ref().is_some_and(|m| !m.meshes.is_empty());
        let hp = if has_mesh {
            self.poses(x, Some(sec.index))?
        } else {
            None
        };
        if let (Some(hp), Some(model)) = (hp, m.as_mut()) {
            if hp.vertices == model.meshes[0].positions.len() {
                let k = if bat {
                    hp.bat_pose()?
                } else {
                    Some(hp.rest_pose()?)
                };
                // Python: `if k:` skips None and pose 0
                if let Some(k) = k.filter(|&k| k != 0) {
                    let block = hp
                        .blocks
                        .get(k)
                        .ok_or_else(|| anyhow!("hand pose {k} does not exist"))?;
                    model.meshes[0].positions = block.clone();
                }
            }
        }
        let meshes = m.map(|m| m.meshes).unwrap_or_default();
        Ok((meshes, fi, data))
    }

    /// One GeoPalette section's model with its attached parts and colour variant
    /// applied, the textures as PNG and composite kind, and the skeleton: what
    /// the glTF and COLLADA writers both start from (Python `export_model`).
    pub fn export_model(&self, e: &Entry, section: usize, opts: &ModelOpts) -> Result<Exported> {
        // the section's own skeleton: a prop pack holds one actor per object
        let bones: Vec<Bone> = if opts.rig {
            match self.actor_for(e, section)? {
                Some(b) if !b.is_empty() => b,
                _ => self.actor(e)?.unwrap_or_default(),
            }
        } else {
            Vec::new()
        };
        let mut m = self.model(e, section, bones.is_empty(), opts.pose)?;
        let data = self.data(e)?;
        let mut fi = self.info(e)?;
        let mut tex_data = data.clone();
        if fi.all_textures().is_empty() {
            // hands and gloves carry no textures: they draw with their character's
            // body texture set, so borrow it when viewed alone
            if let Some(donor) = self.texture_donor(e)? {
                fi = self.info(donor)?;
                tex_data = self.data(donor)?;
            }
        }
        let texs = fi.all_textures();
        let base = self.texture_base(e, section)?;
        if base != 0 {
            // a prop pack (ball.gpc, ball_kage.gpc): each object is followed by its
            // own texture table, and its draws count from that table
            m = Model {
                meshes: m
                    .meshes
                    .iter()
                    .map(|mm| rebuilt_mesh(mm, base, mm.name.clone(), mm.attach))
                    .collect(),
            };
        }
        let used = textures_of(&m.meshes);
        grey_overlays(&mut m.meshes, &texs, 0);
        let (mut pngs, mut modes) = decode(&texs, &tex_data, &used)?;
        if base == 0 {
            masked_layers(&mut m, &texs, &tex_data, &mut pngs, &mut modes)?;
        }
        if let Some(variant) = opts.variant {
            // a colour variant: the same model drawn with the slot's texture set
            if let Some(v) = self.variants(e)?.into_iter().find(|x| x.slot == variant) {
                let ve = self.get(&v.entry.to_string())?;
                let vfi = self.info(ve)?;
                let vdata = self.data(ve)?;
                let (vpngs, vmodes) = decode(&vfi.all_textures(), &vdata, &used)?;
                pngs.update(vpngs);
                modes.extend(vmodes);
            }
        }
        if !bones.is_empty() && !opts.parts.is_empty() {
            let want = Store::part_choices(&opts.parts);
            // past the textures masked_layers made
            let mut next_tex = texs.len().max(pngs.max_key().map_or(0, |k| k + 1));
            for p in self.parts(e)? {
                let Some(&bat) = want.get(&p.name) else {
                    continue;
                };
                let (meshes, pfi, pdata) = self.part_meshes(&p, bat)?;
                let ptexs = pfi.all_textures();
                // hands and gloves carry no textures of their own: their draws index
                // the character's body texture set (skin, glove leather)
                let shift = if ptexs.is_empty() { 0 } else { next_tex };
                let part_tex = textures_of(&meshes);
                let first = m.meshes.len();
                for mm in &meshes {
                    // a table file's side is the file's, not its mesh name's:
                    // Dry Bones' R_glove01 names its mesh L_glove
                    let side_fixed = p.section.is_none()
                        && (mm.name.starts_with("L_") || mm.name.starts_with("R_"));
                    let name = if side_fixed {
                        let head: String = p.name.chars().take(2).collect();
                        let tail: String = mm.name.chars().skip(2).collect();
                        format!("{head}{tail}")
                    } else {
                        mm.name.clone()
                    };
                    let attach = part_bone(&name);
                    m.meshes.push(rebuilt_mesh(mm, shift, name, attach));
                }
                let own = if ptexs.is_empty() { &texs } else { &ptexs };
                grey_overlays(&mut m.meshes[first..], own, shift);
                if !ptexs.is_empty() {
                    let all: HashSet<usize> = (0..ptexs.len()).collect();
                    let (ppngs, pmodes) = decode(&ptexs, &pdata, &all)?;
                    for (i, v) in ppngs.iter() {
                        pngs.insert(next_tex + i, v.to_vec());
                    }
                    modes.extend(pmodes.into_iter().map(|(i, v)| (next_tex + i, v)));
                    next_tex += ptexs.len();
                } else {
                    let want_tex: HashSet<usize> = part_tex
                        .into_iter()
                        .filter(|&t| !pngs.contains(t))
                        .collect();
                    let (bpngs, bmodes) = decode(&texs, &tex_data, &want_tex)?;
                    pngs.update(bpngs);
                    modes.extend(bmodes);
                }
            }
        }
        Ok((m, pngs, modes, bones))
    }

    /// The options for a file that other programs open. A model whose points move always has its
    /// skeleton: without one its parts are turned into place, and its shapes would not be.
    fn with_skeleton(&self, e: &Entry, section: usize, opts: &ModelOpts) -> Result<ModelOpts> {
        Ok(ModelOpts {
            rig: opts.rig
                || self.skin_section(e, section)?.is_some()
                || self.morph_section(e, section)?.is_some(),
            ..opts.clone()
        })
    }

    /// Binary glTF of one section (Python `glb`), cached.
    pub fn glb(&self, e: &Entry, section: usize, opts: &ModelOpts) -> Result<Arc<Vec<u8>>> {
        let opts = &self.with_skeleton(e, section, opts)?;
        let bank_keys = self.own_banks(e, section, &opts.bank_keys)?;
        let key = (
            e.id,
            section as i64,
            format!(
                "{}|{:?}|{}|{:?}|{:?}",
                opts.rig, bank_keys, opts.parts, opts.variant, opts.pose
            ),
        );
        if let Some(g) = lock(&self.models.glb).get(&key) {
            return Ok(g);
        }
        let (m, pngs, modes, bones) = self.export_model(e, section, opts)?;
        let moves = self.moves(e, section, &m)?;
        let g = if !bones.is_empty() {
            let mut owned: Vec<(String, anim::Bank, String)> = Vec::new();
            for k in &bank_keys {
                if let Some((label, b)) = self.bank(k)? {
                    owned.push((label, b, k.clone()));
                }
            }
            let banks: Vec<RigBank> = owned
                .iter()
                .map(|(label, b, k)| RigBank {
                    label: label.clone(),
                    bank: b,
                    key: Some(Value::String(k.clone())),
                })
                .collect();
            gltf::to_glb(&m, &pngs.to_map(), &bones, &moves, &banks, &modes)
        } else {
            gltf::to_glb(&m, &pngs.to_map(), &[], &moves, &[], &modes)
        };
        let g = Arc::new(g);
        lock(&self.models.glb).put(key, g.clone());
        Ok(g)
    }

    /// (COLLADA document, PNGs) for one section. The .dae references the PNGs as
    /// `<stem>_tex<n>.png`, so they belong beside it.
    pub fn collada(
        &self,
        e: &Entry,
        section: usize,
        stem: &str,
        opts: &ModelOpts,
    ) -> Result<(String, Pngs)> {
        let opts = &self.with_skeleton(e, section, opts)?;
        let bank_keys = self.own_banks(e, section, &opts.bank_keys)?;
        let (m, pngs, _modes, bones) = self.export_model(e, section, opts)?;
        let names = tex_names(&pngs, stem);
        let xml = if !bones.is_empty() {
            let mut owned: Vec<(String, anim::Bank)> = Vec::new();
            for k in &bank_keys {
                if let Some(b) = self.bank(k)? {
                    owned.push(b);
                }
            }
            let banks: Vec<RigBank> = owned
                .iter()
                .map(|(label, b)| RigBank {
                    label: label.clone(),
                    bank: b,
                    key: None,
                })
                .collect();
            let sw = self.skin_weights(e, section)?;
            dae::to_dae(&m, &names, &bones, sw.as_ref(), &banks)
        } else {
            dae::to_dae(&m, &names, &[], None, &[])
        };
        Ok((xml, pngs))
    }

    /// The .dae and the PNGs it names, in one zip. A COLLADA document points at
    /// its textures by file name, so on its own it always opens untextured.
    pub fn collada_zip(
        &self,
        e: &Entry,
        section: usize,
        stem: &str,
        opts: &ModelOpts,
    ) -> Result<Vec<u8>> {
        let (xml, pngs) = self.collada(e, section, stem, opts)?;
        dae_zip(stem, &xml, &pngs)
    }

    /// The whole-pack .dae with its PNGs, as `collada_zip` does for one section.
    pub fn scene_collada_zip(&self, e: &Entry, stem: &str) -> Result<Vec<u8>> {
        let (xml, pngs) = self.scene_collada(e, stem)?;
        dae_zip(stem, &xml, &pngs)
    }

    /// Writes a .dae and the PNGs it names into `dest` (Python `write_collada`).
    pub fn write_collada(
        &self,
        e: &Entry,
        section: usize,
        dest: &Path,
        stem: &str,
        opts: &ModelOpts,
    ) -> Result<Vec<PathBuf>> {
        let (xml, pngs) = self.collada(e, section, stem, opts)?;
        std::fs::create_dir_all(dest)?;
        let p = dest.join(format!("{stem}.dae"));
        std::fs::write(&p, xml)?;
        let mut out = vec![p];
        for (i, png) in pngs.iter() {
            let q = dest.join(format!("{stem}_tex{i}.png"));
            std::fs::write(&q, png)?;
            out.push(q);
        }
        Ok(out)
    }

    /// Every GeoPalette section of a pack in one COLLADA document.
    pub fn scene_collada(&self, e: &Entry, stem: &str) -> Result<(String, Pngs)> {
        let (m, pngs, _modes) = self.scene_model(e)?;
        let names = tex_names(&pngs, stem);
        Ok((dae::to_dae(&m, &names, &[], None, &[]), pngs))
    }

    /// Every GeoPalette section of a pack at once, each posed by its own actor:
    /// a stadium is its field, sky and extras together.
    pub fn scene_model(&self, e: &Entry) -> Result<(Model, Pngs, HashMap<usize, String>)> {
        let data = self.data(e)?;
        let fi = self.info(e)?;
        let texs = fi.all_textures();
        let mut posed: Vec<(ModelSummary, Model)> = Vec::new();
        for md in self.models(e)? {
            let m = self.model(e, md.section, true, None)?;
            posed.push((md, m));
        }
        // the extent of a model: its widest bounding-box side
        let extent = |m: &Model| -> f64 {
            let ps: Vec<[f64; 3]> = m
                .meshes
                .iter()
                .flat_map(|mm| mm.positions.iter().copied())
                .collect();
            if ps.is_empty() {
                return 0.0;
            }
            let mut best = 0.0;
            for i in 0..3 {
                let hi = ps
                    .iter()
                    .map(|p| p[i])
                    .reduce(|a, b| if b > a { b } else { a });
                let lo = ps
                    .iter()
                    .map(|p| p[i])
                    .reduce(|a, b| if b < a { b } else { a });
                let span = hi.unwrap_or(0.0) - lo.unwrap_or(0.0);
                if i == 0 || span > best {
                    best = span;
                }
            }
            best
        };
        let main_idx = first_max_index(posed.iter().map(|(md, _)| md.triangles));
        let main_ext = main_idx.map_or(0.0, |i| extent(&posed[i].1));
        let main_tris = main_idx.map_or(0, |i| posed[i].0.triangles);
        let mut meshes: Vec<Mesh> = Vec::new();
        for (i, (md, mut m)) in posed.into_iter().enumerate() {
            // the sky dome spans more than the park with a tiny fraction of its
            // triangles; the viewer draws it inside-out
            let sky = Some(i) != main_idx
                && main_ext != 0.0
                && extent(&m) > main_ext
                && (md.triangles as f64) < (main_tris as f64) * 0.1;
            for mut mm in m.meshes.drain(..) {
                // the sky sections' 加算光, "additive light", is a sun-glare billboard
                let glare = sky && (mm.name.contains("加算光") || mm.name.contains('\u{FFFD}'));
                let tag = if glare {
                    "glare "
                } else if sky {
                    "sky "
                } else {
                    ""
                };
                mm.name = format!("s{} {}{}", md.section, tag, mm.name);
                meshes.push(mm);
            }
        }
        let mut m = Model { meshes };
        let used = textures_of(&m.meshes);
        grey_overlays(&mut m.meshes, &texs, 0);
        let (mut pngs, mut modes) = decode(&texs, &data, &used)?;
        masked_layers(&mut m, &texs, &data, &mut pngs, &mut modes)?;
        Ok((m, pngs, modes))
    }

    /// Every GeoPalette section of a pack in one glTF, cached with the section glbs.
    pub fn scene_glb(&self, e: &Entry) -> Result<Arc<Vec<u8>>> {
        let key = (e.id, -1i64, "scene".to_string());
        if let Some(g) = lock(&self.models.glb).get(&key) {
            return Ok(g);
        }
        let (m, pngs, modes) = self.scene_model(e)?;
        let g = Arc::new(gltf::to_glb(
            &m,
            &pngs.to_map(),
            &[],
            &Moves::default(),
            &[],
            &modes,
        ));
        lock(&self.models.glb).put(key, g.clone());
        Ok(g)
    }

    /// The collision triangles of a stadium pack in the viewer's space (the same
    /// 180-degree turn about X the static model export applies).
    pub fn collision_mesh(&self, e: &Entry) -> Result<CollisionMesh> {
        let data = self.data(e)?;
        let fi = self.info(e)?;
        for s in &fi.sections {
            if collision::is_table(s.magic) {
                let (tris, tags, problems) =
                    collision::triangles(py_slice(&data, s.offset, s.size))?;
                let names: BTreeMap<u16, String> = tags
                    .iter()
                    .map(|&t| (t, collision::surface_name(t)))
                    .collect();
                let flip = |p: collision::Point| [p.0, -p.1, -p.2];
                let triangles = tris
                    .iter()
                    .map(|t| [flip(t.0), flip(t.1), flip(t.2)])
                    .collect();
                return Ok(CollisionMesh {
                    triangles,
                    tags,
                    names,
                    problems,
                });
            }
        }
        Ok(CollisionMesh {
            triangles: Vec::new(),
            tags: Vec::new(),
            names: BTreeMap::new(),
            problems: Vec::new(),
        })
    }

    /// Writes every model of `e` to `dest` as `fmt` ("glb", "obj", "dae", "both",
    /// "all"). Returns the files written, in order.
    pub fn extract_models(&self, e: &Entry, dest: &Path, fmt: &str) -> Result<Vec<PathBuf>> {
        let want = model_formats(fmt);
        let mut out = Vec::new();
        for md in self.models(e)? {
            std::fs::create_dir_all(dest)?;
            let first = md
                .meshes
                .first()
                .ok_or_else(|| anyhow!("model {} of entry {} has no meshes", md.section, e.id))?;
            let stem = format!("s{}_{}", md.section, safe_name(first));
            let opts = ModelOpts::default();
            if want.contains(&"glb") {
                let p = dest.join(format!("{stem}.glb"));
                std::fs::write(&p, self.glb(e, md.section, &opts)?.as_slice())?;
                out.push(p);
            }
            if want.contains(&"dae") {
                out.extend(self.write_collada(e, md.section, dest, &stem, &opts)?);
            }
            if want.contains(&"obj") {
                let m = self.model(e, md.section, true, None)?;
                let p = dest.join(format!("{stem}.obj"));
                std::fs::write(&p, gltf::to_obj(&m, Some(&format!("{stem}.mtl"))))?;
                out.push(p);
                let data = self.data(e)?;
                let fi = self.info(e)?;
                let texs = fi.all_textures();
                let mut mtl = String::new();
                for &i in &md.textures {
                    if let Some((_, t)) = texs.get(i) {
                        let png = dest.join(format!("{stem}_tex{i}.png"));
                        std::fs::write(&png, t.decode_png(&data)?)?;
                        mtl.push_str(&format!(
                            "newmtl tex{i}\nKd 1 1 1\nmap_Kd {stem}_tex{i}.png\n"
                        ));
                    }
                }
                std::fs::write(dest.join(format!("{stem}.mtl")), mtl)?;
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn part_choices_match_python() {
        let w = Store::part_choices("hands, L_bat ,R_glove,bogus");
        assert_eq!(w.get("L_hand"), Some(&true));
        assert_eq!(w.get("R_hand"), Some(&false));
        assert_eq!(w.get("L_bat"), Some(&true));
        assert_eq!(w.get("L_hand_bat"), Some(&true));
        assert_eq!(w.get("R_glove"), Some(&false));
        assert!(!w.contains_key("bogus"));
        let b = Store::part_choices("bat");
        assert_eq!(b.len(), 6);
        assert!(b.values().all(|&v| v));
        let g = Store::part_choices("gloves");
        assert_eq!(g.get("L_glove"), Some(&false));
        // a later token overrides an earlier one
        assert_eq!(Store::part_choices("L_hand,bat").get("L_hand"), Some(&true));
        assert!(Store::part_choices("").is_empty());
    }

    #[test]
    fn part_names_and_bones() {
        assert_eq!(part_bone("L_hand"), Some(19));
        assert_eq!(part_bone("R_glove"), Some(25));
        assert_eq!(part_bone("L_thumb"), None);
        assert_eq!(part_label_name("R_glove01.gpc"), "R_glove");
        assert_eq!(part_label_name("L_hand_00.gpc"), "L_hand");
    }

    #[test]
    fn pngs_keep_insertion_order() {
        let mut p = Pngs::default();
        p.insert(5, vec![1]);
        p.insert(2, vec![2]);
        p.insert(5, vec![3]);
        let keys: Vec<usize> = p.iter().map(|(k, _)| k).collect();
        assert_eq!(keys, vec![5, 2]);
        assert_eq!(p.iter().next().map(|(_, v)| v.to_vec()), Some(vec![3]));
        assert_eq!(p.max_key(), Some(5));
    }

    #[test]
    fn first_max_keeps_the_first_of_equals() {
        assert_eq!(first_max_index([1, 3, 3, 2].into_iter()), Some(1));
        assert_eq!(first_max_index(std::iter::empty::<usize>()), None);
    }

    #[test]
    fn python_slices_never_fail() {
        assert_eq!(py_slice(&[1, 2, 3], 1, 10), &[2, 3]);
        assert!(py_slice(&[1, 2, 3], 9, 2).is_empty());
    }

    #[test]
    fn model_formats_names() {
        assert_eq!(model_formats("both"), vec!["glb", "obj"]);
        assert_eq!(model_formats("xyz"), vec!["xyz"]);
    }

    #[test]
    fn dae_zip_lists_the_dae_then_the_pngs() {
        let mut p = Pngs::default();
        p.insert(3, vec![9, 9]);
        let z = dae_zip("m", "<x/>", &p).unwrap();
        let mut ar = zip::ZipArchive::new(std::io::Cursor::new(z)).unwrap();
        let names: Vec<String> = (0..ar.len())
            .map(|i| ar.by_index(i).unwrap().name().to_string())
            .collect();
        assert_eq!(names, vec!["m.dae", "m_tex3.png"]);
    }
}
