//! Port of zzzzdat/stadiums.py: the seven parks with their file variants and props.
//!
//! The DOL table `StadiumFiles` (0x800EFBE8 in the US build; `layout` finds
//! it in the others) has 21 descriptors, three per stadium in the game's stadium
//! order. Some stadiums use three distinct files
//! (Mario Stadium), some two, some one file for all three slots. Every stadium
//! file is a section container: one or two big GeoPalettes (the park and its
//! sky dome), tiny placeholder meshes, per-section actors, a texture table and
//! 0x..4300 tables of float records (placement/collision data, not decoded).
//! Mario Stadium also has a props table (`StadiumPropFiles` in game.rel).
//!
//! `detail` is the per-park view (sky colour, model rows, prop rows). It reads
//! models, sections, textures and banks through `Store`.

use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::Arc;

use anyhow::{anyhow, bail, Result};
use serde::Serialize;

use crate::c3;
use crate::catalog;
use crate::game::{Game, ARCHIVE_NAME};
use crate::index::{load_binaries, Entry};
use crate::layout::Layout;
use crate::placement;
use crate::store::models::BankRef;
use crate::store::{lock, Store};

/// Where the stadium table is in the DOL (the US address until `layout::use_layout`).
pub static STADIUM_VA: AtomicU64 = AtomicU64::new(0x800E_FBE8);
pub const SLOTS_PER_STADIUM: usize = 3;
/// In table order; identified from the rendered parks (lava arena, palace, jungle river, toy sign).
pub const NAMES: [&str; 7] = [
    "Mario Stadium",
    "Bowser Castle",
    "Wario Palace",
    "Yoshi Park",
    "Peach's Garden",
    "DK Jungle",
    "Toy Field",
];
/// Each park's prop pack, in the same order: the seven descriptors of game.rel's
/// `StadiumPropFiles` table (named by the decomp on the US disc; the packs' own
/// embedded names find them on the other builds). Waves for the stadium by the
/// sea, Bowser's parts, Chain Chomps and the sandstorm, Piranha Plants, the
/// garden's parts, barrels with the Klaptrap and the river, the toy parts.
pub const PROP_LABELS: [&str; 7] = [
    "sea00.gpc",
    "Parts01.gpc",
    "wanwan_00.gpc",
    "packun.gpc",
    "parts00_00.gpc",
    "taru00.gpc",
    "parts0600_00.gpc",
];

fn zzzz(entries: &[Entry]) -> impl Iterator<Item = &Entry> {
    entries.iter().filter(|e| e.archive == ARCHIVE_NAME)
}

/// The prop pack of each stadium, in `NAMES` order (None where not found).
pub fn prop_packs(entries: &[Entry]) -> Vec<Option<&Entry>> {
    let tbl: Vec<&Entry> = zzzz(entries)
        .filter(|e| catalog::table_of(e, None) == "StadiumPropFiles" && e.kind == "container")
        .collect();
    if tbl.len() == NAMES.len() {
        return tbl.into_iter().map(Some).collect();
    }
    let mut by_label: HashMap<&str, &Entry> = HashMap::new();
    for e in zzzz(entries) {
        if e.kind == "container"
            && PROP_LABELS.contains(&e.label.as_str())
            && !by_label.contains_key(e.label.as_str())
            && e.tag.is_empty()
        {
            by_label.insert(e.label.as_str(), e);
        }
    }
    PROP_LABELS
        .iter()
        .map(|lb| by_label.get(lb).copied())
        .collect()
}

/// The entry each of the 21 `StadiumFiles` descriptors points at (None where
/// no entry does). Lookup is by the `dol:.data:` reference of each entry; the
/// first entry to name an address keeps it.
fn slot_entries(entries: &[Entry]) -> Vec<Option<&Entry>> {
    let mut by_va: HashMap<u64, &Entry> = HashMap::new();
    for e in zzzz(entries) {
        for r in &e.refs {
            if let Some(rest) = r.strip_prefix("dol:.data:") {
                let head = rest.split(':').next().unwrap_or("");
                if let Some(va) = catalog::parse_hex(head.split(' ').next().unwrap_or("")) {
                    by_va.entry(va).or_insert(e);
                }
            }
        }
    }
    let base = STADIUM_VA.load(Relaxed);
    (0..NAMES.len() * SLOTS_PER_STADIUM)
        .map(|i| by_va.get(&(base + i as u64 * 16)).copied())
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StadiumFile {
    pub entry: u64,
    pub textures: u64,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StadiumSummary {
    pub id: usize,
    pub name: &'static str,
    pub files: Vec<StadiumFile>,
    pub thumb: Option<u64>,
}

/// One row per park: its distinct files, in slot order, and the first as thumbnail.
pub fn summary(entries: &[Entry]) -> Vec<StadiumSummary> {
    let slots = slot_entries(entries);
    NAMES
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let mut files: Vec<StadiumFile> = Vec::new();
            for e in slots[i * SLOTS_PER_STADIUM..(i + 1) * SLOTS_PER_STADIUM]
                .iter()
                .flatten()
            {
                if !files.iter().any(|f| f.entry == e.id) {
                    files.push(StadiumFile {
                        entry: e.id,
                        textures: e.ntex,
                        size: e.size,
                    });
                }
            }
            let thumb = files.first().map(|f| f.entry);
            StadiumSummary {
                id: i,
                name,
                files,
                thumb,
            }
        })
        .collect()
}

/// game.rel's `.data` section (empty when the game has no game.rel).
pub fn game_rel_data(game: &Game, layout: &Layout) -> Result<Vec<u8>> {
    for b in load_binaries(game, layout)? {
        if b.module == "game" {
            let (o, n) = b
                .sections
                .iter()
                .find(|s| s.name == ".data")
                .map_or((0, 0), |s| (s.offset, s.len));
            let end = o.saturating_add(n).min(b.data.len());
            let start = o.min(end);
            return Ok(b.data[start..end].to_vec());
        }
    }
    Ok(Vec::new())
}

/// The sky dome's mean colour and whether it reads as night (Python `_sky`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Sky {
    pub rgb: [i64; 3],
    pub night: bool,
}

/// One model row of a file (Python `_model_rows`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ModelRow {
    pub section: usize,
    pub meshes: Vec<String>,
    pub triangles: usize,
    /// how many textures the model uses
    pub textures: usize,
}

/// A bank a prop model plays (Python `_prop_rows`' `banks`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BankName {
    pub key: String,
    pub name: String,
}

/// A prop pack's model with what the scene needs to draw it (Python `_prop_rows`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PropRow {
    pub section: usize,
    pub meshes: Vec<String>,
    pub triangles: usize,
    pub textures: usize,
    /// the pack's own actor places it, away from the origin
    pub fixed: bool,
    pub instances: Vec<placement::Instance>,
    /// "day" or "night" for a model with a twin, else null
    pub when: Option<&'static str>,
    pub banks: Vec<BankName>,
    pub title: String,
}

/// One stadium file (Python `detail`'s `files`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FileDetail {
    pub entry: u64,
    /// the slots (0..3) that use this file
    pub slots: Vec<usize>,
    pub textures: u64,
    pub size: u64,
    pub sky: Option<Sky>,
    pub models: Vec<ModelRow>,
    pub triangles: usize,
    pub sections: usize,
}

/// A park's prop pack (Python `detail`'s `props`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PropDetail {
    pub entry: u64,
    pub name: String,
    pub triangles: usize,
    pub textures: u64,
    pub models: Vec<PropRow>,
    pub banks: Vec<BankRef>,
}

/// The per-park view (Python `detail`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Detail {
    pub id: usize,
    pub name: &'static str,
    pub files: Vec<FileDetail>,
    pub props: Vec<PropDetail>,
    pub thumb: Option<u64>,
}

/// The park's view, cached per park (Python `detail`). Errors where Python raises.
pub fn detail(store: &Store, sid: usize) -> Result<Arc<Detail>> {
    if sid >= NAMES.len() {
        bail!("no stadium {sid}");
    }
    if let Some(d) = lock(&store.models.stadium).get(&sid) {
        return Ok(d.clone());
    }
    let slots = slot_entries(&store.entries);
    let mut files: Vec<FileDetail> = Vec::new();
    for (k, e) in slots[sid * SLOTS_PER_STADIUM..(sid + 1) * SLOTS_PER_STADIUM]
        .iter()
        .enumerate()
    {
        let Some(e) = e else {
            continue;
        };
        if let Some(f) = files.iter_mut().find(|f| f.entry == e.id) {
            f.slots.push(k);
            continue;
        }
        let rows = store.models(e)?;
        files.push(FileDetail {
            entry: e.id,
            slots: vec![k],
            textures: e.ntex,
            size: e.size,
            sky: sky(store, e)?,
            models: rows
                .iter()
                .map(|m| ModelRow {
                    section: m.section,
                    meshes: m.meshes.clone(),
                    triangles: m.triangles,
                    textures: m.textures.len(),
                })
                .collect(),
            triangles: rows.iter().map(|m| m.triangles).sum(),
            sections: store.info(e)?.sections.len(),
        });
    }
    let mut props = Vec::new();
    if let Some(pack) = prop_packs(&store.entries)[sid] {
        let ms = store.models(pack)?;
        if !ms.is_empty() {
            let label = pack.label.as_str();
            props.push(PropDetail {
                entry: pack.id,
                name: label.rsplit_once('.').map_or(label, |(a, _)| a).to_string(),
                triangles: ms.iter().map(|m| m.triangles).sum(),
                textures: pack.ntex,
                models: prop_rows(store, sid, pack)?,
                banks: store.banks(pack)?,
            });
        }
    }
    let thumb = files.first().map(|f| f.entry);
    let d = Arc::new(Detail {
        id: sid,
        name: NAMES[sid],
        files,
        props,
        thumb,
    });
    lock(&store.models.stadium).insert(sid, d.clone());
    Ok(d)
}

/// The sky section's mean colour and night flag (Python `_sky`). None when the
/// file has no sky section or the sky draws no texture.
fn sky(store: &Store, e: &Entry) -> Result<Option<Sky>> {
    let data = store.data(e)?;
    let fi = store.info(e)?;
    let Some(sky_sec) = fi
        .sections
        .iter()
        .find(|s| s.kind == "geopalette" && s.index == 4)
    else {
        return Ok(None);
    };
    let used: Vec<usize> = match c3::parse_geopalette(&data, sky_sec.offset)? {
        Some(m) => m
            .meshes
            .iter()
            .flat_map(|mm| mm.draws.iter().filter_map(|d| d.texture))
            .collect::<BTreeSet<usize>>()
            .into_iter()
            .collect(),
        None => Vec::new(),
    };
    if used.is_empty() {
        return Ok(None);
    }
    let texs = fi.all_textures();
    let mut rgb = [0f64; 3];
    for &n in &used {
        let (_, t) = texs
            .get(n)
            .ok_or_else(|| anyhow!("texture {n} of entry {} does not exist", e.id))?;
        // Python decodes the texture's PNG (lossless) and reduces it to 4x4 RGB
        let rgba = t.decode_rgba(&data)?;
        let px = resize_rgb_bicubic(&rgba, t.width, t.height, 4, 4);
        for (i, c) in rgb.iter_mut().enumerate() {
            let s: u64 = px.iter().map(|p| u64::from(p[i])).sum();
            *c += s as f64 / 16.0 / used.len() as f64;
        }
    }
    let lum = 0.299 * rgb[0] + 0.587 * rgb[1] + 0.114 * rgb[2];
    Ok(Some(Sky {
        rgb: [rgb[0] as i64, rgb[1] as i64, rgb[2] as i64],
        night: lum < 60.0,
    }))
}

/// The bicubic filter with Pillow's a = -0.5.
fn bicubic(x: f64) -> f64 {
    const A: f64 = -0.5;
    let x = x.abs();
    if x < 1.0 {
        ((A + 2.0) * x - (A + 3.0)) * x * x + 1.0
    } else if x < 2.0 {
        (((x - 5.0) * x + 8.0) * x - 4.0) * A
    } else {
        0.0
    }
}

/// Pillow's `precompute_coeffs` for one axis, with the 22-bit fixed-point
/// weights of its 8-bit path: (first input index, weights) per output index.
fn resample_coeffs(in_size: usize, out_size: usize) -> Vec<(usize, Vec<i64>)> {
    let scale = in_size as f64 / out_size as f64;
    let filterscale = if scale < 1.0 { 1.0 } else { scale };
    let support = 2.0 * filterscale;
    let ss = 1.0 / filterscale;
    (0..out_size)
        .map(|xx| {
            let center = (xx as f64 + 0.5) * scale;
            let mut xmin = (center - support + 0.5) as i64;
            if xmin < 0 {
                xmin = 0;
            }
            let mut xmax = (center + support + 0.5) as i64;
            if xmax > in_size as i64 {
                xmax = in_size as i64;
            }
            xmax -= xmin;
            let mut w: Vec<f64> = (0..xmax)
                .map(|x| bicubic((x as f64 + xmin as f64 - center + 0.5) * ss))
                .collect();
            let ww: f64 = w.iter().fold(0.0, |acc, &v| acc + v);
            let k = w
                .iter_mut()
                .map(|v| {
                    if ww != 0.0 {
                        *v /= ww;
                    }
                    let scaled = if *v < 0.0 {
                        -0.5 + *v * (1i64 << 22) as f64
                    } else {
                        0.5 + *v * (1i64 << 22) as f64
                    };
                    scaled as i64
                })
                .collect();
            (xmin as usize, k)
        })
        .collect()
}

/// Pillow's 8-bit rounding and clipping of a fixed-point sum.
fn clip8(ss: i64) -> u8 {
    (ss >> 22).clamp(0, 255) as u8
}

/// `Image.open(..).convert("RGB").resize((out_w, out_h))` with Pillow's default
/// BICUBIC filter: the RGB of `rgba` (`w` x `h`, RGBA8), horizontal pass first,
/// each pass rounded to 8 bits. Returns the output pixels row by row.
fn resize_rgb_bicubic(rgba: &[u8], w: usize, h: usize, out_w: usize, out_h: usize) -> Vec<[u8; 3]> {
    let src: Vec<[u8; 3]> = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| [p[0], p[1], p[2]])
        .collect();
    let hc = resample_coeffs(w, out_w);
    let vc = resample_coeffs(h, out_h);
    let mut tmp = vec![[0u8; 3]; h * out_w];
    for y in 0..h {
        for (xx, (xmin, k)) in hc.iter().enumerate() {
            let mut ss = [1i64 << 21; 3];
            for (j, &kv) in k.iter().enumerate() {
                let p = src[y * w + xmin + j];
                for c in 0..3 {
                    ss[c] += i64::from(p[c]) * kv;
                }
            }
            tmp[y * out_w + xx] = [clip8(ss[0]), clip8(ss[1]), clip8(ss[2])];
        }
    }
    let mut out = vec![[0u8; 3]; out_w * out_h];
    for (yy, (ymin, k)) in vc.iter().enumerate() {
        for xx in 0..out_w {
            let mut ss = [1i64 << 21; 3];
            for (j, &kv) in k.iter().enumerate() {
                let p = tmp[(ymin + j) * out_w + xx];
                for c in 0..3 {
                    ss[c] += i64::from(p[c]) * kv;
                }
            }
            out[yy * out_w + xx] = [clip8(ss[0]), clip8(ss[1]), clip8(ss[2])];
        }
    }
    out
}

/// The prop rows of a pack (Python `_prop_rows`).
fn prop_rows(store: &Store, sid: usize, pack: &Entry) -> Result<Vec<PropRow>> {
    let summaries = store.models(pack)?;
    let inst = game_rel_data(&store.game, &store.resolve_layout())
        .map(|rel| placement::instances(&rel, sid))
        .unwrap_or_default();
    let twins = placement::night_twins(sid);
    let banks = store.banks(pack)?;
    let mut rows = Vec::new();
    for md in summaries {
        let sec = md.section;
        let m = store.model(pack, sec, true, None)?;
        let ps: Vec<[f64; 3]> = m
            .meshes
            .iter()
            .flat_map(|mm| mm.positions.iter().copied())
            .collect();
        let mid = |axis: usize| -> f64 {
            let hi = ps
                .iter()
                .map(|p| p[axis])
                .reduce(|a, b| if b > a { b } else { a });
            let lo = ps
                .iter()
                .map(|p| p[axis])
                .reduce(|a, b| if b < a { b } else { a });
            (hi.unwrap_or(0.0) + lo.unwrap_or(0.0)) / 2.0
        };
        let (cx, cz) = if ps.is_empty() {
            (0.0, 0.0)
        } else {
            (mid(0), mid(2))
        };
        // an object the pack places itself stands away from the origin; the
        // instanced ones are modelled around it
        let fixed = (cx * cx + cz * cz).powf(0.5) > 5.0;
        let instances = inst.get(&(sec as u32)).cloned().unwrap_or_default();
        let when = if twins.iter().any(|&(day, _)| day as usize == sec) {
            Some("day")
        } else if twins.iter().any(|&(_, night)| night as usize == sec) {
            Some("night")
        } else {
            None
        };
        let bank_names: Vec<BankName> = banks
            .iter()
            .filter(|b| b.model == Some(Some(sec)) && b.sequences.is_some_and(|n| n > 0))
            .map(|b| BankName {
                key: b.key.clone(),
                name: b.label.clone(),
            })
            .collect();
        // what to call it in a list: its first mesh, its animation's name when that says more
        let first = md.meshes.first().cloned().unwrap_or_default();
        let mut title = first.clone();
        if let Some(b0) = bank_names.first() {
            if !first.contains(b0.name.as_str()) {
                title.push_str(&format!(" · {}", b0.name));
            }
        }
        if let Some(w) = when {
            title.push_str(&format!(" ({w})"));
        }
        rows.push(PropRow {
            section: sec,
            meshes: md.meshes,
            triangles: md.triangles,
            textures: md.textures.len(),
            fixed,
            instances,
            when,
            banks: bank_names,
            title,
        });
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resize_keeps_a_flat_colour() {
        let rgba: Vec<u8> = [200u8, 100, 7, 255].repeat(64 * 64);
        let out = resize_rgb_bicubic(&rgba, 64, 64, 4, 4);
        assert_eq!(out.len(), 16);
        assert!(out.iter().all(|p| *p == [200, 100, 7]));
    }

    #[test]
    fn resize_of_a_tiny_texture_upsamples() {
        let rgba = vec![10u8, 20, 30, 255];
        let out = resize_rgb_bicubic(&rgba, 1, 1, 4, 4);
        assert!(out.iter().all(|p| *p == [10, 20, 30]));
    }

    #[test]
    fn clip8_clamps() {
        assert_eq!(clip8(-1), 0);
        assert_eq!(clip8(255 << 22), 255);
        assert_eq!(clip8(1 << 30), 255);
        assert_eq!(clip8(3 << 21), 1);
    }

    #[test]
    fn one_row_per_park_with_no_entries() {
        let _g = crate::layout::test_lock();
        let rows = summary(&[]);
        assert_eq!(rows.len(), 7);
        assert_eq!(rows[0].name, "Mario Stadium");
        assert!(rows.iter().all(|r| r.files.is_empty() && r.thumb.is_none()));
    }

    #[test]
    fn prop_packs_empty_without_entries() {
        let _g = crate::layout::test_lock();
        let packs = prop_packs(&[]);
        assert_eq!(packs.len(), 7);
        assert!(packs.iter().all(Option::is_none));
    }
}
