//! Puts a glTF file in place of one of the models in a game file.
//!
//! `remodel.rs` makes the model. This decides what the new one may have that the old one
//! doesn't, and puts the model and its new textures into the file.

use std::collections::{BTreeSet, HashMap};

use anyhow::{anyhow, bail, Context, Result};

use crate::formats::{FileInfo, Section, Texture};
use crate::geo::Palette;
use crate::glb::Scene;
use crate::gx;
use crate::index::Entry;
use crate::park_size::is_stadium;
use crate::rebase::{append_textures, rebuild_container, NewTexture};
use crate::remodel::{replace, Picture, Rules};
use crate::store::models::ModelOpts;
use crate::store::Store;

/// The file with its new model.
#[derive(Debug)]
pub struct Imported {
    pub data: Vec<u8>,
    pub triangles: usize,
    pub textures: usize,
    pub notes: Vec<String>,
}

struct Target {
    old: Palette,
    export: Scene,
    rules: Rules,
    /// the section with the model's textures, and how many of them came with the game
    table: Option<usize>,
    own: usize,
}

/// The model in a section.
fn read(st: &Store, e: &Entry, section: usize) -> Result<Palette> {
    let info = st.info(e)?;
    let data = st.data(e)?;
    let s = info
        .sections
        .get(section)
        .filter(|s| s.kind == "geopalette")
        .with_context(|| format!("section {section} is not a model"))?;
    Palette::read(&data[s.offset..(s.offset + s.size).min(data.len())])
}

/// The section with a model's textures, which are counted from its start.
fn table_of(st: &Store, e: &Entry, info: &FileInfo, section: usize) -> Result<Option<usize>> {
    let base = st.texture_base(e, section)?;
    let mut first = info.textures.len();
    for s in &info.sections {
        if !s.textures.is_empty() && first == base {
            return Ok(Some(s.index));
        }
        first += s.textures.len();
    }
    Ok(None)
}

/// The textures that a model draws with.
fn numbers(p: &mut Palette) -> impl Iterator<Item = &mut u32> {
    p.objects
        .iter_mut()
        .flat_map(|o| &mut o.states)
        .filter(|s| s.id == 1)
        .map(|s| &mut s.setting)
}

/// Reads the model to replace, or says why it can't be.
fn target(st: &Store, e: &Entry, section: usize) -> Result<Target> {
    let info = st.info(e)?;
    // Every import starts from the original model. So the names of its materials always mean the
    // same, and what one import leaves out can be in the next.
    let mut was = st.as_it_was(e)?;
    let kind = |s: &Section| s.index == section && s.kind == "geopalette";
    if !info.sections.iter().any(kind) {
        bail!("section {section} is not a model");
    }
    let mut old = read(st, &was, section);
    let same = |old: &Palette| {
        let now = read(st, e, section).ok()?;
        let names = |p: &Palette| p.objects.iter().map(|o| o.name.clone()).collect::<Vec<_>>();
        (names(old) == names(&now)).then_some(())
    };
    if was.id != e.id && old.as_ref().ok().and_then(same).is_none() {
        // the whole file was replaced with another
        was = e.clone();
        old = read(st, &was, section);
    }
    let old = old.context("this model can't be replaced, because it can't be read whole")?;
    let bends = old.objects.iter().any(|o| o.interleaved);
    if bends || st.poses(&was, Some(section))?.is_some() {
        bail!("this model bends with a skeleton, and the editor can't replace those yet");
    }
    let opts = ModelOpts {
        rig: true,
        ..ModelOpts::default()
    };
    let mut export = Scene::read(&st.glb(&was, section, &opts)?)?;
    if was.id != e.id {
        // the pictures as they are now
        let now = Scene::read(&st.glb(e, section, &opts)?)?;
        for m in &mut export.materials {
            if let Some(n) = now.materials.iter().find(|n| n.name == m.name) {
                m.picture.clone_from(&n.picture);
            }
        }
    }

    let table = table_of(st, e, &info, section)?;
    let own = match table.and_then(|t| st.info(&was).ok()?.sections.get(t).cloned()) {
        Some(s) => s.textures.len(),
        None => 0,
    };
    let new_materials = table
        .map(|t| info.sections[t].textures.len())
        .ok_or("its textures are in another file".to_string());
    let bones = st.actor_for(&was, section)?.unwrap_or_default();
    let ground = bones
        .iter()
        .filter(|b| b.shadows)
        .filter_map(|b| Some(usize::from(b.geo?)))
        .collect();
    let path = st.paths.get(&e.id).map(String::as_str).unwrap_or_default();
    let rules = if is_stadium(path) {
        Rules {
            new_parts: Ok(()),
            missing_parts: Ok(()),
            new_materials,
            ground,
        }
    } else {
        let moves = st
            .banks(e)?
            .iter()
            .any(|b| b.model.flatten().is_none_or(|m| m == section));
        Rules {
            new_parts: match moves {
                true => Err("its animations move each part by its number".into()),
                false => Ok(()),
            },
            missing_parts: Err(match moves {
                true => "its animations move each part by its number".into(),
                false => "the game's code can look for a part by its number".into(),
            }),
            new_materials,
            ground,
        }
    };
    let out = Target {
        old,
        export,
        rules,
        table,
        own,
    };
    // a model whose export leaves something out would lose it
    replace(&out.old, &out.export, &out.export, &Rules::strict()).map_err(|_| {
        anyhow!(
            "this model can't be replaced, because it is drawn in a way that a glTF file can't \
             hold, and would lose part of its look"
        )
    })?;
    Ok(out)
}

/// Why the model can't be replaced, or None when it can.
pub fn refusal(st: &Store, e: &Entry, section: usize) -> Option<String> {
    target(st, e, section).err().map(|e| format!("{e:#}"))
}

/// The entry's file with the model in `section` made from the glTF file `glb`.
pub fn import(st: &Store, e: &Entry, section: usize, glb: &[u8]) -> Result<Imported> {
    let t = target(st, e, section)?;
    let new = Scene::read(glb)?;
    let made = replace(&t.old, &t.export, &new, &t.rules)?;
    let mut palette = made.palette;
    let data = st.data(e)?;
    let info = st.info(e)?;
    let mut changed = HashMap::new();
    if let Some(table) = t.table {
        let s = &info.sections[table];
        // the textures of earlier imports stay as long as another model draws with them
        let mut others = Vec::new();
        for o in info.sections.iter().filter(|o| o.kind == "geopalette") {
            if o.index != section && table_of(st, e, &info, o.index)? == Some(table) {
                others.push((o.index, read(st, e, o.index)));
            }
        }
        let plain = |x: &Texture| x.mips == 0 && x.tlut_count == 0;
        let had = s.textures.len();
        let mut own = t.own.min(had);
        if others.iter().any(|o| o.1.is_err()) || !s.textures[own..].iter().all(plain) {
            own = had;
        }
        let mut others: Vec<(usize, Palette)> = others
            .into_iter()
            .filter_map(|(i, p)| Some((i, p.ok()?)))
            .collect();
        let used: BTreeSet<usize> = others
            .iter_mut()
            .flat_map(|(_, p)| numbers(p))
            .chain(numbers(&mut palette))
            .map(|n| (*n & 0x1FFF) as usize)
            .filter(|&n| n >= own)
            .collect();
        let mut added: Vec<NewTexture> = Vec::new();
        let mut moved = HashMap::new();
        for n in used {
            let new = match s.textures.get(n) {
                Some(x) => {
                    let at = x.base + x.data_offset;
                    let size = gx::encoded_size(x.fmt, x.width, x.height)?;
                    NewTexture {
                        width: x.width,
                        height: x.height,
                        format: x.fmt,
                        pixels: data
                            .get(at..at + size)
                            .context("a texture is cut short")?
                            .to_vec(),
                    }
                }
                None => encoded(made.pictures.get(n - had).context("a texture is missing")?)?,
            };
            let at = added.iter().position(|a| *a == new);
            let at = at.unwrap_or_else(|| {
                added.push(new);
                added.len() - 1
            });
            moved.insert(n as u32, (own + at) as u32);
        }
        let renumber = |p: &mut Palette| {
            let mut any = false;
            for n in numbers(p) {
                if let Some(&to) = moved.get(&(*n & 0x1FFF)) {
                    any |= to != *n & 0x1FFF;
                    *n = *n & !0x1FFF | to;
                }
            }
            any
        };
        renumber(&mut palette);
        for (i, p) in &mut others {
            if renumber(p) {
                changed.insert(*i, p.write()?);
            }
        }
        if own < had || !added.is_empty() {
            let end = Some(s.offset + s.size);
            let new = append_textures(&data, s.offset, &s.textures[..own], &added, end)?;
            changed.insert(table, new);
        }
    }
    changed.insert(section, palette.write()?);
    Ok(Imported {
        data: rebuild_container(&data, &info.sections, &changed)?,
        triangles: new
            .meshes
            .iter()
            .flat_map(|m| &m.parts)
            .map(|p| p.triangles.len())
            .sum(),
        textures: made.pictures.len(),
        notes: made.notes,
    })
}

/// A picture in one of the console's formats.
fn encoded(p: &Picture) -> Result<NewTexture> {
    // the compressed one has no steps between seen and not seen
    let steps = p.rgba.as_chunks::<4>().0.iter();
    let format = match steps.map(|p| p[3]).any(|a| (16..240).contains(&a)) {
        true => gx::GX_TF_RGB5A3,
        false => gx::GX_TF_CMPR,
    };
    Ok(NewTexture {
        width: p.width,
        height: p.height,
        format,
        pixels: gx::encode(format, p.width, p.height, &p.rgba, None)?,
    })
}
