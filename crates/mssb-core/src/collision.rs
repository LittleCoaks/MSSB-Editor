//! Port of zzzzdat/collision.py.
//!
//! Stadium collision meshes: the fence, wall, ground and dugout surfaces of a park.
//!
//! Every stadium pack carries, right after its skeletons, a section whose magic
//! is `00 NN 43 00` (NN = record count) followed by NN u32 record offsets.
//! Record 0 lists a bounding box per record; the others are runs of GX-style
//! primitives:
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

use anyhow::{anyhow, Result};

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
    (4, "foul line"),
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
    let n = *section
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_magic() {
        assert_eq!(surface_name(1), "grass");
        assert_eq!(surface_name(0x80 | 4), "foul line (foul)");
        assert_eq!(surface_name(0x7F), "surface 127");
        assert!(is_table(0x0001_4300));
        assert!(!is_table(0x0000_4300));
        assert!(!is_table(0x0001_4301));
    }

    #[test]
    fn strip_and_list_triangles() {
        // header: count 2, record 1 at offset 0x0C
        let mut s = vec![0u8, 2, 0x43, 0];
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
            triangles(&[0, 1]).unwrap().2,
            vec!["no records".to_string()]
        );
    }
}
