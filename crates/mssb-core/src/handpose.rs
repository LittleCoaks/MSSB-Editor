//! Port of zzzzdat/handpose.py.
//!
//! Hand-pose sections: the vertex sets a hand model switches between.
//!
//! Every hand container (the L/R_hand and glove files of the master table and
//! the hand table at 0x800F5D98) carries a section with version word 0x40001
//! after its GeoPalette. It holds `n` complete position sets for the hand's
//! vertices, in the mesh's own quantisation, and the animation event tracks
//! (codes 0x64xx in the sub-items 4..6 and the shared sets) pick one per frame.
//!
//! ```text
//!     0x00 u32 0x40001   0x04 u32 0x10000   0x08 u32 0x24 (offset of the header below)
//!     0x24 u16 poses  u16 1   ...   0x32 u16 vertex count
//!     0x3c u32 offset[poses]  (each block: vertex count x 3 x s16)
//! ```
//!
//! This is also where the bat lives: the batting hands (`L/R_hand07`, 556
//! triangles) model the bat as triangles collapsed onto the palm in the rest
//! pose; poses 2 and 3 pull them out into a 1.8-unit bat held in the fist. The
//! simpler hands (`L/R_hand00`) have three poses: open, holding the bat, and
//! hidden (Shy Guy's: the ball, the bat, and nothing; see `Poses::rest_pose`).
//! There is no separate bat file for characters with hands.

use anyhow::{anyhow, Result};

use crate::anim::py_sum;

pub const POSE_VERSION: u32 = 0x40001;

#[derive(Debug, Clone, PartialEq)]
pub struct Poses {
    pub count: usize,
    pub vertices: usize,
    /// per pose, one position per vertex
    pub blocks: Vec<Vec<[f64; 3]>>,
    /// longest bounding-box side of each pose
    pub extents: Vec<f64>,
    /// bounding-box size of each pose per axis
    pub axes: Vec<[f64; 3]>,
    /// the mesh's draws, as vertex ids (from the GeoPalette); set by the caller
    pub groups: Option<Vec<Vec<usize>>>,
}

fn u16_at(data: &[u8], off: usize) -> Option<u16> {
    let b: [u8; 2] = data.get(off..off.checked_add(2)?)?.try_into().ok()?;
    Some(u16::from_be_bytes(b))
}

fn u32_at(data: &[u8], off: usize) -> Option<u32> {
    let b: [u8; 4] = data.get(off..off.checked_add(4)?)?.try_into().ok()?;
    Some(u32::from_be_bytes(b))
}

fn i16_at(data: &[u8], off: usize) -> Option<i16> {
    let b: [u8; 2] = data.get(off..off.checked_add(2)?)?.try_into().ok()?;
    Some(i16::from_be_bytes(b))
}

/// Python's `max()` over floats: the first largest item.
fn py_max(xs: &[f64]) -> Option<f64> {
    let mut it = xs.iter().copied();
    let first = it.next()?;
    Some(it.fold(first, |m, x| if x > m { x } else { m }))
}

/// Python's `min()` over floats: the first smallest item.
fn py_min(xs: &[f64]) -> Option<f64> {
    let mut it = xs.iter().copied();
    let first = it.next()?;
    Some(it.fold(first, |m, x| if x < m { x } else { m }))
}

impl Poses {
    /// Distance across the vertices `ids` of pose `k`, the diagonal of their
    /// bounding box. None where Python raises: a vertex id or pose past the
    /// data, or no vertices.
    pub fn diagonal(&self, k: usize, ids: &[usize]) -> Option<f64> {
        let block = self.blocks.get(k)?;
        let pts: Vec<[f64; 3]> = ids
            .iter()
            .map(|&i| block.get(i).copied())
            .collect::<Option<_>>()?;
        if pts.is_empty() {
            return None;
        }
        let mut spans = [0.0f64; 3];
        for (c, span) in spans.iter_mut().enumerate() {
            let xs: Vec<f64> = pts.iter().map(|q| q[c]).collect();
            let hi = py_max(&xs)?;
            let lo = py_min(&xs)?;
            *span = hi - lo;
        }
        let total = py_sum(spans.iter().map(|s| s.powf(2.0)));
        Some(total.powf(0.5))
    }

    /// The pose that pulls the bat out. The bat is a draw of its own that
    /// lies collapsed inside the palm at rest (a few hundredths of a unit
    /// across) and unfolds to a bat's length in the bat poses; Donkey Kong's
    /// fist closes at the same time, so the whole mesh does not grow. Without
    /// the draws, fall back to the pose that grows the mesh most along an
    /// axis, if it grows by at least 1.6x.
    ///
    /// Err where c3.py raises (a draw that names a vertex past the posed set).
    pub fn bat_pose(&self) -> Result<Option<usize>> {
        if self.count == 0 {
            return Ok(None);
        }
        if let Some(groups) = &self.groups {
            // measured over every character: bats unfold from under 0.06 to
            // 0.99 (Peach) .. 2.93 (Bowser); the ball in the palm and the
            // gloves' hidden draws reach 0.29 .. 0.86
            let mut best: Option<usize> = None;
            let mut best_len = 0.0;
            for ids in groups {
                if ids.len() < 4 || self.diagonal_or_err(0, ids)? > 0.1 {
                    continue;
                }
                for k in 1..self.count {
                    let d = self.diagonal_or_err(k, ids)?;
                    if d >= 0.9 && d > best_len {
                        best = Some(k);
                        best_len = d;
                    }
                }
            }
            if best.is_some() {
                return Ok(best);
            }
            // Dry Bones' bat shares the hand's draw, so fall through
        }
        let Some(&rest) = self.axes.first() else {
            return Ok(None);
        };
        if rest.contains(&0.0) {
            return Ok(None);
        }
        let growth = |i: usize| -> Result<f64> {
            let axes = self
                .axes
                .get(i)
                .ok_or_else(|| anyhow!("pose {i} has no bounding box"))?;
            let ratios: Vec<f64> = axes.iter().zip(rest.iter()).map(|(a, b)| a / b).collect();
            py_max(&ratios).ok_or_else(|| anyhow!("empty bounding box"))
        };
        let mut k = 0;
        let mut k_growth = growth(0)?;
        for i in 1..self.count {
            let g = growth(i)?;
            if g > k_growth {
                k = i;
                k_growth = g;
            }
        }
        Ok(if k_growth >= 1.6 { Some(k) } else { None })
    }

    fn diagonal_or_err(&self, k: usize, ids: &[usize]) -> Result<f64> {
        self.diagonal(k, ids)
            .ok_or_else(|| anyhow!("draw names a vertex outside pose {k}"))
    }

    /// The pose a hand shows when it holds nothing: of the poses other
    /// than the bat pose, the one that draws the fewest vertices (ties go to
    /// the lower pose). That is pose 0 for nearly every hand, since the ball
    /// and the bat unfold only in their own poses. Shy Guy's hands are the
    /// exception: his file has no hand at all (he has none; the sleeves end
    /// empty), only a ball in pose 0, the bat in pose 1 and nothing in pose
    /// 2, so drawing pose 0 on his wrists shows two baseballs.
    pub fn rest_pose(&self) -> Result<usize> {
        let groups = match &self.groups {
            Some(g) if !g.is_empty() && self.count >= 2 => g,
            _ => return Ok(0),
        };
        let bat = self.bat_pose()?;
        let drawn = |k: usize| -> Result<usize> {
            let mut total = 0;
            for ids in groups {
                if self.diagonal_or_err(k, ids)? > 0.1 {
                    total += ids.len();
                }
            }
            Ok(total)
        };
        let mut best: Option<(usize, usize)> = None;
        for k in 0..self.count {
            if Some(k) == bat {
                continue;
            }
            let key = (drawn(k)?, k);
            if best.is_none_or(|b| key < b) {
                best = Some(key);
            }
        }
        Ok(best.map_or(0, |(_, k)| k))
    }
}

/// Mesh vertex index for each posed vertex, if pose 0 at scale `sc` is the
/// rest mesh (in order, possibly skipping some mesh vertices); else None.
fn align(raw0: &[i16], sc: f64, rest: &[[f64; 3]]) -> Option<Vec<usize>> {
    let nv = raw0.len() / 3;
    if nv > rest.len() {
        return None;
    }
    let mut order = Vec::with_capacity(nv);
    let mut j = 0;
    for i in 0..nv {
        let q = [
            f64::from(raw0[i * 3]) / sc,
            f64::from(raw0[i * 3 + 1]) / sc,
            f64::from(raw0[i * 3 + 2]) / sc,
        ];
        while j < rest.len() && (0..3).any(|c| (q[c] - rest[j][c]).abs() >= 1e-6) {
            j += 1;
        }
        if j == rest.len() {
            return None;
        }
        order.push(j);
        j += 1;
    }
    Some(order)
}

pub fn is_poses(data: &[u8], base: usize) -> bool {
    base + 0x40 <= data.len() && u32_at(data, base) == Some(POSE_VERSION)
}

/// Parse a 0x40001 section. `rest` (the mesh's positions) fixes the
/// quantisation shift: pose 0 is always the rest pose, so the shift that
/// reproduces it is the right one; without it 10 fraction bits are assumed.
pub fn parse_poses(data: &[u8], base: usize, rest: Option<&[[f64; 3]]>) -> Option<Poses> {
    if !is_poses(data, base) {
        return None;
    }
    let n = u16_at(data, base + 0x24)? as usize;
    let one = u16_at(data, base + 0x26)?;
    let nv = u16_at(data, base + 0x32)? as usize;
    if n == 0 || nv == 0 || one != 1 || base + 0x3c + n * 4 > data.len() {
        return None;
    }
    let mut raw: Vec<Vec<i16>> = Vec::with_capacity(n);
    for i in 0..n {
        let o = u32_at(data, base + 0x3c + 4 * i)? as usize;
        let p = base + o;
        if p + nv * 6 > data.len() {
            return None;
        }
        let block = (0..nv * 3)
            .map(|k| i16_at(data, p + 2 * k))
            .collect::<Option<Vec<i16>>>()?;
        raw.push(block);
    }
    let mut shift = 10;
    let mut order: Option<Vec<usize>> = None;
    if let Some(rest) = rest.filter(|r| !r.is_empty()) {
        for s in 4..16 {
            let sc = f64::from(1u32 << s);
            order = align(&raw[0], sc, rest);
            if order.is_some() {
                shift = s;
                break;
            }
        }
    }
    let sc = f64::from(1u32 << shift);
    let mut blocks: Vec<Vec<[f64; 3]>> = raw
        .iter()
        .map(|v| {
            (0..nv)
                .map(|i| {
                    [
                        f64::from(v[i * 3]) / sc,
                        f64::from(v[i * 3 + 1]) / sc,
                        f64::from(v[i * 3 + 2]) / sc,
                    ]
                })
                .collect()
        })
        .collect();
    let mut nv = nv;
    if let (Some(order), Some(rest)) = (&order, rest) {
        if order.len() != rest.len() {
            // the mesh has vertices the pose sets leave alone (Donkey Kong's hands:
            // 327 in the mesh, 301 posed): those keep their rest position
            let full: Vec<Vec<[f64; 3]>> = blocks
                .iter()
                .map(|b| {
                    let mut fb = rest.to_vec();
                    for (i, &j) in order.iter().enumerate() {
                        if let (Some(slot), Some(src)) = (fb.get_mut(j), b.get(i)) {
                            *slot = *src;
                        }
                    }
                    fb
                })
                .collect();
            blocks = full;
            nv = rest.len();
        }
    }
    let mut extents = Vec::with_capacity(blocks.len());
    let mut axes = Vec::with_capacity(blocks.len());
    for b in &blocks {
        let mut size = [0.0f64; 3];
        for (c, s) in size.iter_mut().enumerate() {
            let xs: Vec<f64> = b.iter().map(|p| p[c]).collect();
            let lo = py_min(&xs)?;
            let hi = py_max(&xs)?;
            *s = hi - lo;
        }
        axes.push(size);
        extents.push(py_max(&size)?);
    }
    Some(Poses {
        count: n,
        vertices: nv,
        blocks,
        extents,
        axes,
        groups: None,
    })
}
