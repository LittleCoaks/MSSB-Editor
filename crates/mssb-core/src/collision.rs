//! Port of zzzzdat/collision.py.
//!
//! Stadium collision meshes: the fence, wall, ground and dugout surfaces of a park.
//!
//! Every stadium pack carries, right after its skeletons, a section whose magic
//! is `00 NN 43 00` (NN = how many groups) followed by NN + 1 u32 record offsets.
//! Record 0 lists a bounding box per group; the others are runs of GX-style
//! primitives, up to one with n = 0:
//!
//! ```text
//!     u16 kind, u16 n        kind 1: triangle strip, n triangles, n + 2 points
//!                            kind 0: triangle list,  n triangles, 3n points
//!     points of f32 x, f32 y, f32 z, u16 tag, u16 0   (tag = BALL_COLLISION_TYPE,
//!                            see SURFACES; bit 0x80 marks foul territory)
//! ```
//!
//! This is game.rel's TriangleGroup / CollisionTriangle (collision_primitives.h
//! in the decomp): checkTriangleCollisions walks the list, takes a strip's
//! triangles with alternating winding, and reads the surface type from the
//! newest vertex of the triangle that was hit. Coordinates are in the stadium's
//! actor space, so they line up with the posed meshes.

use std::collections::{BTreeMap, HashMap};

use anyhow::{anyhow, ensure, Result};

use crate::surface::strips;

/// A point: x, y, z as f64 (each f32 widened, as Python's struct unpack does).
pub type Point = (f64, f64, f64);
/// Three points.
pub type Triangle = (Point, Point, Point);

/// game.rel's BALL_COLLISION_TYPE (collision_primitives.h in the decomp); 0x80 = foul territory
pub const SURFACES: [(u16, &str); 12] = [
    (0, "none"),
    (1, "grass"),
    (2, "wall"),
    (3, "structure"),
    (4, "foul pole"), // BALL_COLLISION_TYPE_FOUL_LINE
    (5, "unclimbable wall"),
    (6, "dirt"),
    (7, "pit wall"),
    (8, "pit"),
    (9, "rough terrain"),
    (10, "water"),
    (11, "Chain Chomp hazard"),
];
pub const FOUL: u16 = 0x80;

/// The name of a surface tag. Tags outside the table read "surface N"; the foul bit adds " (foul)".
pub fn surface_name(tag: u16) -> String {
    let base = tag & 0x7F;
    let name = match SURFACES.iter().find(|(k, _)| *k == base) {
        Some((_, n)) => n.to_string(),
        None => format!("surface {base}"),
    };
    if tag & FOUL != 0 {
        format!("{name} (foul)")
    } else {
        name
    }
}

/// True when a section's magic (read as a big-endian u32) is a collision table.
pub fn is_table(magic: u32) -> bool {
    (magic & 0xFFFF) == 0x4300 && (magic >> 16) != 0
}

fn be_u16(b: &[u8], off: usize) -> Result<u16> {
    match b.get(off..off + 2) {
        Some(s) => Ok(u16::from_be_bytes([s[0], s[1]])),
        None => Err(anyhow!("struct.unpack_from: short buffer at {off:#x}")),
    }
}

fn be_u32(b: &[u8], off: usize) -> Result<u32> {
    match b.get(off..off + 4) {
        Some(s) => Ok(u32::from_be_bytes([s[0], s[1], s[2], s[3]])),
        None => Err(anyhow!("struct.unpack_from: short buffer at {off:#x}")),
    }
}

fn be_f32(b: &[u8], off: usize) -> Result<f64> {
    Ok(f32::from_bits(be_u32(b, off)?) as f64)
}

/// The triangles of a collision section: (triangles, surface tag per triangle, problems).
///
/// Errors where Python raises: a section too short for its record count, or a read past its end.
pub fn triangles(section: &[u8]) -> Result<(Vec<Triangle>, Vec<u16>, Vec<String>)> {
    let n = 1 + *section
        .get(1)
        .ok_or_else(|| anyhow!("collision section too short"))? as usize;
    if n < 2 || 4 + n * 4 > section.len() {
        return Ok((Vec::new(), Vec::new(), vec!["no records".to_string()]));
    }
    let offs: Vec<i64> = (0..n)
        .map(|i| be_u32(section, 4 + i * 4).map(i64::from))
        .collect::<Result<_>>()?;
    let mut tris: Vec<Triangle> = Vec::new();
    let mut tags: Vec<u16> = Vec::new();
    let mut problems: Vec<String> = Vec::new();
    for i in 1..n {
        let o = offs[i];
        let end = if i + 1 < n {
            offs[i + 1]
        } else {
            section.len() as i64
        };
        let mut pos = o;
        while pos + 4 <= end {
            let p = pos as usize;
            let kind = be_u16(section, p)?;
            let count = be_u16(section, p + 2)? as usize;
            if count == 0 {
                break;
            }
            if kind != 0 && kind != 1 {
                if end - pos > 4 {
                    problems.push(format!(
                        "record {i}: unknown element kind {kind:#x} at +{:#x}",
                        pos - o
                    ));
                }
                break;
            }
            let npts = if kind == 1 { count + 2 } else { count * 3 };
            if pos + 4 + npts as i64 * 16 > end {
                problems.push(format!(
                    "record {i}: element at +{:#x} overruns the record",
                    pos - o
                ));
                break;
            }
            let mut pts: Vec<(Point, u16)> = Vec::with_capacity(npts);
            for k in 0..npts {
                let q = p + 4 + k * 16;
                if q + 16 > section.len() {
                    return Err(anyhow!("collision point at {q:#x} runs past the section"));
                }
                let x = be_f32(section, q)?;
                let y = be_f32(section, q + 4)?;
                let z = be_f32(section, q + 8)?;
                let tag = be_u16(section, q + 12)?;
                pts.push(((x, y, z), tag));
            }
            if kind == 1 {
                for k in 0..count {
                    let (a, b, c) = (pts[k], pts[k + 1], pts[k + 2]);
                    tris.push(if k % 2 == 0 {
                        (a.0, b.0, c.0)
                    } else {
                        (c.0, b.0, a.0)
                    });
                    tags.push(c.1); // the game reads the type from the newest vertex
                }
            } else {
                for k in 0..count {
                    let (a, b, c) = (pts[3 * k], pts[3 * k + 1], pts[3 * k + 2]);
                    tris.push((a.0, b.0, c.0));
                    tags.push(c.1);
                }
            }
            pos += 4 + npts as i64 * 16;
        }
    }
    Ok((tris, tags, problems))
}

/// The most boxes that the game can test: it keeps a byte for each in a list of 256, and the count
/// in the section is a byte.
const MOST_BOXES: usize = 255;
/// How many triangles a box holds at most, unless there would be too many boxes. The game tests
/// each triangle of a box that a ball's path goes through. The original parks have 40 to 160.
const PER_BOX: usize = 96;

/// A triangle to write, with its surface tag.
pub type Face = ([[f32; 3]; 3], u16);

/// A collision section with these triangles, each with its surface tag.
pub fn write(triangles: &[Face]) -> Result<Vec<u8>> {
    ensure!(!triangles.is_empty(), "a stadium needs some collision");
    let most = PER_BOX.max(triangles.len().div_ceil(MOST_BOXES / 2));
    let mut groups = Vec::new();
    split(triangles.to_vec(), most, &mut groups);
    let mut boxes = Vec::new();
    let mut records = Vec::new();
    for g in &groups {
        let corners = || g.iter().flat_map(|t| &t.0);
        for (from, more, sign) in [
            (f32::INFINITY, f32::min as fn(f32, f32) -> f32, -1.0),
            (f32::NEG_INFINITY, f32::max, 1.0),
        ] {
            for axis in 0..3 {
                // a little larger, so a path that ends on the surface goes through the box
                let v = corners().map(|c| c[axis]).fold(from, more) + sign * 0.01;
                boxes.extend(v.to_be_bytes());
            }
        }
        records.push(record(g));
    }
    let mut out = vec![0, groups.len() as u8, 0x43, 0];
    let mut at = 4 + 4 * (groups.len() + 1);
    for size in std::iter::once(boxes.len()).chain(records.iter().map(Vec::len)) {
        out.extend((at as u32).to_be_bytes());
        at += size;
    }
    out.extend(boxes);
    out.extend(records.concat());
    Ok(out)
}

/// Halves the triangles by their place until each group has `most` or fewer.
fn split(mut all: Vec<Face>, most: usize, out: &mut Vec<Vec<Face>>) {
    if all.len() <= most {
        out.push(all);
        return;
    }
    let middle = |t: &Face, axis: usize| t.0.iter().map(|c| c[axis]).sum::<f32>();
    let width = |axis: usize| {
        let all = all.iter().map(|t| middle(t, axis));
        let (lo, hi) = all.fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), v| {
            (lo.min(v), hi.max(v))
        });
        hi - lo
    };
    let axis = match width(0) > width(2) {
        true => 0,
        false => 2,
    };
    all.sort_by(|a, b| middle(a, axis).total_cmp(&middle(b, axis)));
    let rest = all.split_off(all.len() / 2);
    split(all, most, out);
    split(rest, most, out);
}

/// A group's triangles, as strips where they share a side and a surface.
fn record(group: &[Face]) -> Vec<u8> {
    let mut points: Vec<[f32; 3]> = Vec::new();
    let mut known = HashMap::new();
    let mut by_tag: BTreeMap<u16, Vec<[usize; 3]>> = BTreeMap::new();
    for (t, tag) in group {
        let numbered = t.map(|p| {
            *known.entry(p.map(f32::to_bits)).or_insert_with(|| {
                points.push(p);
                points.len() - 1
            })
        });
        by_tag.entry(*tag).or_default().push(numbered);
    }
    let mut out = Vec::new();
    let mut run = |kind: u16, count: usize, corners: &[usize], tag: u16| {
        out.extend(kind.to_be_bytes());
        out.extend((count as u16).to_be_bytes());
        for &c in corners {
            out.extend(points[c].iter().flat_map(|v| v.to_be_bytes()));
            out.extend(tag.to_be_bytes());
            out.extend([0, 0]);
        }
    };
    for (tag, all) in by_tag {
        let (long, single) = strips(&all);
        for s in &long {
            run(1, s.len() - 2, s, tag);
        }
        for part in single.chunks(0xFFFF) {
            run(0, part.len(), part.as_flattened(), tag);
        }
    }
    out.extend([0; 4]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_what_it_reads() {
        // a floor of 40 by 40 squares in two surfaces, and a wall with both of its sides
        let mut all = Vec::new();
        for x in 0..40u8 {
            for z in 0..40u8 {
                let p = |a: u8, b: u8| [f32::from(x + a), 0.0, f32::from(z + b)];
                let tag = if x < 20 { 1 } else { 6 };
                all.push(([p(0, 0), p(1, 0), p(1, 1)], tag));
                all.push(([p(0, 0), p(1, 1), p(0, 1)], tag));
            }
        }
        let wall = [[0.0, 0.0, 40.0], [40.0, 0.0, 40.0], [40.0, -8.0, 40.0]];
        all.push((wall, FOUL | 2));
        all.push(([wall[2], wall[1], wall[0]], FOUL | 2));
        let section = write(&all).unwrap();
        assert!(is_table(u32::from_be_bytes([
            section[0], section[1], section[2], section[3]
        ])));
        let (tris, tags, problems) = triangles(&section).unwrap();
        assert!(problems.is_empty(), "{problems:?}");
        let turned = |mut all: Vec<([[u32; 3]; 3], u16)>| {
            for (t, _) in &mut all {
                let first = (0..3).min_by_key(|&i| t[i]).unwrap();
                t.rotate_left(first);
            }
            all.sort_unstable();
            all
        };
        let got = tris.iter().zip(tags).map(|(t, tag)| {
            let p = |p: Point| [p.0 as f32, p.1 as f32, p.2 as f32].map(f32::to_bits);
            ([p(t.0), p(t.1), p(t.2)], tag)
        });
        let want = all
            .iter()
            .map(|(t, tag)| (t.map(|p| p.map(f32::to_bits)), *tag));
        assert_eq!(turned(got.collect()), turned(want.collect()));
        // strips take a third of the room
        assert!(section.len() < all.len() * 28, "{}", section.len());
        assert!(write(&[]).is_err());
    }

    #[test]
    fn names_and_magic() {
        assert_eq!(surface_name(1), "grass");
        assert_eq!(surface_name(0x80 | 4), "foul pole (foul)");
        assert_eq!(surface_name(0x7F), "surface 127");
        assert!(is_table(0x0001_4300));
        assert!(!is_table(0x0000_4300));
        assert!(!is_table(0x0001_4301));
    }

    #[test]
    fn strip_and_list_triangles() {
        // header: one group, record 1 at offset 0x0C
        let mut s = vec![0u8, 1, 0x43, 0];
        s.extend_from_slice(&[0, 0, 0, 0]); // record 0's offset
        s.extend_from_slice(&[0, 0, 0, 0x0C]); // record 1 at +0x0C
        let pt = |x: f32, tag: u16| {
            let mut v = Vec::new();
            v.extend_from_slice(&x.to_be_bytes());
            v.extend_from_slice(&0f32.to_be_bytes());
            v.extend_from_slice(&0f32.to_be_bytes());
            v.extend_from_slice(&tag.to_be_bytes());
            v.extend_from_slice(&[0, 0]);
            v
        };
        // one strip of 1 triangle (3 points)
        s.extend_from_slice(&[0, 1, 0, 1]);
        s.extend_from_slice(&pt(1.0, 2));
        s.extend_from_slice(&pt(2.0, 3));
        s.extend_from_slice(&pt(3.0, 4));
        let (tris, tags, problems) = triangles(&s).unwrap();
        assert_eq!(
            tris,
            vec![((1.0, 0.0, 0.0), (2.0, 0.0, 0.0), (3.0, 0.0, 0.0))]
        );
        assert_eq!(tags, vec![4]);
        assert!(problems.is_empty());
    }

    #[test]
    fn short_inputs() {
        assert!(triangles(&[]).is_err());
        assert_eq!(
            triangles(&[0, 0]).unwrap().2,
            vec!["no records".to_string()]
        );
    }
}
