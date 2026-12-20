//! Port of zzzzdat/dolphin.py.
//!
//! Dolphin texture-dump names, so exported PNGs can go straight into a
//! Dolphin custom-texture pack (User/Load/Textures/<disc id>/, GYQE01 for the
//! American disc).
//!
//! Dolphin names a dumped texture
//!
//! ```text
//! tex1_<w>x<h>[_m]_<hash>[_<tlut hash>]_<format>.png
//! ```
//!
//! where the hashes are XXH64 (seed 0) of the base level's raw GX-encoded
//! bytes, block-aligned exactly as they sit in the file, and of the palette
//! bytes for C4/C8/C14X2 textures; `_m` marks a texture whose mip chain is
//! loaded, and <format> is the GX format number (C4 = 8, C8 = 9, CMPR = 14...).
//! The hash never covers mip levels, so it is the same bytes we store.

use anyhow::Result;

use crate::formats::{span, Texture};
use crate::gx;

const P1: u64 = 0x9E3779B185EBCA87;
const P2: u64 = 0xC2B2AE3D27D4EB4F;
const P3: u64 = 0x165667B19E3779F9;
const P4: u64 = 0x85EBCA77C2B2AE63;
const P5: u64 = 0x27D4EB2F165667C5;

fn round(acc: u64, lane: u64) -> u64 {
    acc.wrapping_add(lane.wrapping_mul(P2))
        .rotate_left(31)
        .wrapping_mul(P1)
}

fn merge(acc: u64, v: u64) -> u64 {
    (acc ^ round(0, v)).wrapping_mul(P1).wrapping_add(P4)
}

/// The little-endian u64 at `p`; the callers keep `p + 8` within the data.
fn le64(data: &[u8], p: usize) -> u64 {
    let mut b = [0u8; 8];
    if let Some(s) = data.get(p..p + 8) {
        b.copy_from_slice(s);
    }
    u64::from_le_bytes(b)
}

/// The little-endian u32 at `p`; the callers keep `p + 4` within the data.
fn le32(data: &[u8], p: usize) -> u32 {
    let mut b = [0u8; 4];
    if let Some(s) = data.get(p..p + 4) {
        b.copy_from_slice(s);
    }
    u32::from_le_bytes(b)
}

/// XXH64 of `data` (the standard algorithm; Python's `dolphin.xxh64`).
pub fn xxh64(data: &[u8], seed: u64) -> u64 {
    let n = data.len();
    let mut p = 0usize;
    let mut h = if n >= 32 {
        let mut v1 = seed.wrapping_add(P1).wrapping_add(P2);
        let mut v2 = seed.wrapping_add(P2);
        let mut v3 = seed;
        let mut v4 = seed.wrapping_sub(P1);
        while p + 32 <= n {
            v1 = round(v1, le64(data, p));
            v2 = round(v2, le64(data, p + 8));
            v3 = round(v3, le64(data, p + 16));
            v4 = round(v4, le64(data, p + 24));
            p += 32;
        }
        let mut h = v1
            .rotate_left(1)
            .wrapping_add(v2.rotate_left(7))
            .wrapping_add(v3.rotate_left(12))
            .wrapping_add(v4.rotate_left(18));
        h = merge(h, v1);
        h = merge(h, v2);
        h = merge(h, v3);
        merge(h, v4)
    } else {
        seed.wrapping_add(P5)
    };
    h = h.wrapping_add(n as u64);
    while p + 8 <= n {
        h ^= round(0, le64(data, p));
        h = h.rotate_left(27).wrapping_mul(P1).wrapping_add(P4);
        p += 8;
    }
    if p + 4 <= n {
        h ^= (le32(data, p) as u64).wrapping_mul(P1);
        h = h.rotate_left(23).wrapping_mul(P2).wrapping_add(P3);
        p += 4;
    }
    while p < n {
        h ^= (data[p] as u64).wrapping_mul(P5);
        h = h.rotate_left(11).wrapping_mul(P1);
        p += 1;
    }
    h ^= h >> 33;
    h = h.wrapping_mul(P2);
    h ^= h >> 29;
    h = h.wrapping_mul(P3);
    h ^= h >> 32;
    h
}

/// The Dolphin dump name (without .png) of texture record `t` in `data`.
/// `mips` overrides the `_m` marker; by default it follows the record's mip count.
pub fn texture_name(data: &[u8], t: &Texture, mips: Option<bool>) -> Result<String> {
    let size = gx::encoded_size(t.fmt, t.width, t.height)?;
    let start = t.abs_data_offset();
    let h = xxh64(span(data, start, start + size), 0);
    let mut name = format!("tex1_{}x{}", t.width, t.height);
    if mips.unwrap_or(t.mips > 0) {
        name.push_str("_m");
    }
    name.push_str(&format!("_{h:016x}"));
    if matches!(t.fmt, gx::GX_TF_C4 | gx::GX_TF_C8 | gx::GX_TF_C14X2) && t.tlut_count != 0 {
        let ts = t.base + t.tlut_offset;
        let th = xxh64(span(data, ts, ts + t.tlut_count * 2), 0);
        name.push_str(&format!("_{th:016x}"));
    }
    name.push_str(&format!("_{}", t.fmt));
    Ok(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formats::identify;

    #[test]
    fn xxh64_vectors() {
        assert_eq!(xxh64(b"", 0), 0xEF46DB3751D8E999);
        assert_eq!(xxh64(b"a", 0), 0xD24EC4F1A98C6E5B);
        assert_eq!(xxh64(b"abc", 0), 0x44BC2CF5AD770999);
        assert_ne!(xxh64(b"abc", 1), xxh64(b"abc", 0));
    }

    /// Two textures as `tests/test_dolphin.py` builds them: a 16x8 CMPR texture
    /// with two mip levels, and an 8x8 C8 texture with a 256-entry palette.
    fn two_texture_table() -> Vec<u8> {
        let mut table = vec![0u8; 0x40];
        let mut body: Vec<u8> = Vec::new();
        let base = 0x40;
        let doff0 = base + body.len();
        for (w, h) in [(16, 8), (8, 4), (4, 2)] {
            let size = gx::encoded_size(14, w, h).unwrap_or(0);
            body.resize(body.len() + size, 0);
        }
        while !body.len().is_multiple_of(32) {
            body.push(0);
        }
        let toff1 = base + body.len();
        body.resize(body.len() + 512, 7);
        let doff1 = base + body.len();
        body.resize(body.len() + gx::encoded_size(9, 8, 8).unwrap_or(0), 3);
        // (w, h, fmt, mips, tlut_fmt, tlut_count, data offset, tlut offset)
        let recs = [
            (16usize, 8usize, 14u8, 2u8, 0u8, 0usize, doff0, 0usize),
            (8, 8, 9, 0, 2, 256, doff1, toff1),
        ];
        for (i, &(w, h, fmt, mips, tf, tc, doff, toff)) in recs.iter().enumerate() {
            let rec = &mut table[i * 0x20..(i + 1) * 0x20];
            let count: u16 = if i == 0 { 2 } else { 0 };
            rec[0..2].copy_from_slice(&count.to_be_bytes());
            rec[4..8].copy_from_slice(&(doff as u32).to_be_bytes());
            rec[8..12].copy_from_slice(&(toff as u32).to_be_bytes());
            rec[12..14].copy_from_slice(&(h as u16).to_be_bytes());
            rec[14..16].copy_from_slice(&(w as u16).to_be_bytes());
            rec[16..20].copy_from_slice(&[1, 1, 1, 1]);
            rec[26] = mips;
            rec[27] = fmt;
            rec[28..30].copy_from_slice(&(tc as u16).to_be_bytes());
            rec[30] = tf;
        }
        table.extend(body);
        table
    }

    #[test]
    fn texture_name_rule() {
        let data = two_texture_table();
        let fi = identify(&data).expect("identify");
        let (t0, t1) = (&fi.textures[0], &fi.textures[1]);
        let n0 = texture_name(&data, t0, None).expect("name");
        let n1 = texture_name(&data, t1, None).expect("name");
        let size = gx::encoded_size(14, 16, 8).expect("size");
        let start = t0.abs_data_offset();
        let h0 = xxh64(&data[start..start + size], 0);
        assert_eq!(n0, format!("tex1_16x8_m_{h0:016x}_14")); // mipmapped, no palette
        assert!(n1.starts_with("tex1_8x8_") && n1.ends_with("_9"));
        assert_eq!(n1.matches('_').count(), 4); // palette hash present
        assert_eq!(
            texture_name(&data, t0, Some(false)).expect("name"),
            format!("tex1_16x8_{h0:016x}_14")
        );
    }
}
