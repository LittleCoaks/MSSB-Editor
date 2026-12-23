//! Port of zzzzdat/rebase.py.
//!
//! Rebuild a section container or a texture table with sections of new sizes.
//!
//! The in-place writers keep every offset in a file fixed, so a texture can only
//! be swapped for one of the same size. This module lifts that: a section
//! container is a header of u32 section offsets (the first is the header size)
//! followed by the sections, and every section addresses its own contents
//! relative to its own start (GeoPalettes, actors, animation banks, skins and
//! hand poses all do), so a section can be replaced by a blob of any size and
//! the ones after it slide along, 32-byte aligned as the originals are. A
//! texture table is a run of 0x20-byte records followed by pixel data and
//! palettes at offsets relative to the table, and models refer to textures by
//! index, so the table can be rebuilt with any texture at any size.
//!
//! Not covered: files whose descriptors sit in the master table's ARAM chunk,
//! which the game loads whole and packed, so those must keep their size (the
//! editor refuses to grow them).

use std::collections::HashMap;

use anyhow::{anyhow, bail, Context, Result};

use crate::formats::{span, Section, Texture};
use crate::gx;

const ALIGN: usize = 32;

/// Size of one texture record in a texture table.
const RECORD: usize = 0x20;

fn pad(b: &mut Vec<u8>) {
    let n = (ALIGN - b.len() % ALIGN) % ALIGN;
    b.resize(b.len() + n, 0);
}

/// Python `struct.unpack_from(">I", data, pos)`.
fn be_u32_at(data: &[u8], pos: usize) -> Option<u32> {
    let b = data.get(pos..pos.checked_add(4)?)?;
    Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

/// Python `struct.unpack_from(">H", data, pos)`.
fn be_u16_at(data: &[u8], pos: usize) -> Option<u16> {
    let b = data.get(pos..pos.checked_add(2)?)?;
    Some(u16::from_be_bytes([b[0], b[1]]))
}

/// `data` with the sections whose index is in `replaced` swapped for the
/// given bytes; the header keeps its size and slot order, and every section
/// starts on a 32-byte boundary.
pub fn rebuild_container(
    data: &[u8],
    sections: &[Section],
    replaced: &HashMap<usize, Vec<u8>>,
) -> Result<Vec<u8>> {
    let hdr =
        be_u32_at(data, 0).ok_or_else(|| anyhow!("container header runs past the end"))? as usize;
    let nslots = hdr / 4;
    let slots: Vec<usize> = (0..nslots)
        .map(|k| be_u32_at(data, k * 4).map(|v| v as usize))
        .collect::<Option<Vec<usize>>>()
        .ok_or_else(|| anyhow!("container slots run past the end"))?;
    let mut out = vec![0u8; hdr];
    pad(&mut out);
    let mut new_offsets: HashMap<usize, usize> = HashMap::new();
    for s in sections {
        // a prop pack lists some sections more than once: they stay one section
        if new_offsets.contains_key(&s.offset) {
            continue;
        }
        let new = sections
            .iter()
            .filter(|x| x.offset == s.offset)
            .find_map(|x| replaced.get(&x.index));
        let blob: Vec<u8> = match new {
            Some(b) => b.clone(),
            None => span(data, s.offset, s.offset + s.size).to_vec(),
        };
        new_offsets.insert(s.offset, out.len());
        out.extend_from_slice(&blob);
        pad(&mut out);
    }
    for (k, &o) in slots.iter().enumerate() {
        if k == 0 {
            out[0..4].copy_from_slice(&u32::try_from(hdr)?.to_be_bytes());
        } else if o != 0 {
            let at = *new_offsets
                .get(&o)
                .ok_or_else(|| anyhow!("container slot {k} points at no section ({o:#x})"))?;
            let at = u32::try_from(at)?;
            out[k * 4..k * 4 + 4].copy_from_slice(&at.to_be_bytes());
        }
    }
    Ok(out)
}

/// A texture record's new size and pixels, for `rebuild_texture_table`.
#[derive(Debug, Clone, PartialEq)]
pub struct TextureChange {
    pub width: usize,
    pub height: usize,
    /// every mip level, encoded
    pub pixels: Vec<u8>,
    /// TLUT bytes, or None
    pub tlut: Option<Vec<u8>>,
    /// levels beyond the base
    pub mips: u32,
}

/// Place `blob` at the end of `out` (32-byte aligned) and return its relative
/// offset. A blob with the same original relative offset as an earlier one is
/// not written again: records that shared pixel data keep sharing it.
fn put(
    out: &mut Vec<u8>,
    placed: &mut HashMap<usize, usize>,
    blob: &[u8],
    orig_rel: Option<usize>,
) -> usize {
    if let Some(o) = orig_rel {
        if let Some(&at) = placed.get(&o) {
            return at;
        }
    }
    let off = out.len();
    out.extend_from_slice(blob);
    pad(out);
    if let Some(o) = orig_rel {
        placed.insert(o, off);
    }
    off
}

/// The (w, h) of a texture's base level and each mip level (the same as
/// `texedit::level_dims`).
fn level_dims(t: &Texture) -> Vec<(usize, usize)> {
    let mut dims = Vec::new();
    let (mut w, mut h) = (t.width, t.height);
    for _ in 0..=t.mips {
        dims.push((w, h));
        w = (w / 2).max(1);
        h = (h / 2).max(1);
    }
    dims
}

/// A texture that a table doesn't have yet, without smaller levels.
#[derive(Debug, Clone, PartialEq)]
pub struct NewTexture {
    pub width: usize,
    pub height: usize,
    /// one without a palette
    pub format: u32,
    pub pixels: Vec<u8>,
}

/// The bytes of a texture table with the textures `texs`, which are the table's own or only the
/// first of them, and then `new`.
pub fn append_textures(
    data: &[u8],
    base: usize,
    texs: &[Texture],
    new: &[NewTexture],
    end: Option<usize>,
) -> Result<Vec<u8>> {
    let old = rebuild_texture_table(data, base, texs, &HashMap::new(), end)?;
    let mut out = old[..texs.len() * RECORD].to_vec();
    let had = be_u16_at(data, base).context("the texture table is cut short")?;
    let start = (usize::from(had) * RECORD).next_multiple_of(ALIGN);
    let count = texs.len() + new.len();
    out.resize((count * RECORD).next_multiple_of(ALIGN), 0);
    let pixels_at = out.len();
    out[..2].copy_from_slice(&u16::try_from(count)?.to_be_bytes());
    out.extend(&old[start..]);
    for i in 0..texs.len() {
        // the offsets of the pixels and of the palette, which not every texture has
        for at in [i * RECORD + 4, i * RECORD + 8] {
            let v = be_u32_at(&out, at).context("a texture record is cut short")?;
            if v != 0 {
                let v = u32::try_from(v as usize - start + pixels_at)?;
                out[at..at + 4].copy_from_slice(&v.to_be_bytes());
            }
        }
    }
    for (i, t) in new.iter().enumerate() {
        let r = (texs.len() + i) * RECORD;
        let pixels = u32::try_from(out.len())?;
        out[r + 4..r + 8].copy_from_slice(&pixels.to_be_bytes());
        out[r + 12..r + 14].copy_from_slice(&u16::try_from(t.height)?.to_be_bytes());
        out[r + 14..r + 16].copy_from_slice(&u16::try_from(t.width)?.to_be_bytes());
        // repeats both ways, and is smoothed near and far, as the game's own
        out[r + 16..r + 20].copy_from_slice(&[1; 4]);
        out[r + 27] = u8::try_from(t.format)?;
        out.extend(&t.pixels);
        pad(&mut out);
    }
    Ok(out)
}

/// The bytes of a texture table (records + data) with `changes` applied,
/// keyed by record index. Unchanged textures keep their pixels; records that
/// shared pixel data or a palette keep sharing it.
///
/// The records are edited in place as raw bytes. The only fields written are
/// the data and palette offsets, and for a changed texture the size and mip
/// count; everything else in each record is copied as it was.
pub fn rebuild_texture_table(
    data: &[u8],
    base: usize,
    texs: &[Texture],
    changes: &HashMap<usize, TextureChange>,
    end: Option<usize>,
) -> Result<Vec<u8>> {
    let count = be_u16_at(data, base)
        .ok_or_else(|| anyhow!("texture table header runs past the end"))? as usize;
    let mut out: Vec<u8> = span(data, base, base + count * RECORD).to_vec();
    pad(&mut out);
    let mut placed: HashMap<usize, usize> = HashMap::new(); // original relative offset -> new relative offset
    let limit = end.unwrap_or(data.len());
    for t in texs {
        let rec = base + t.index * RECORD;
        let mut fields: [u8; RECORD] = data
            .get(rec..rec + RECORD)
            .ok_or_else(|| anyhow!("texture record {} runs past the end", t.index))?
            .try_into()?;
        let doff: usize;
        let toff: usize;
        if let Some(ch) = changes.get(&t.index) {
            doff = put(&mut out, &mut placed, &ch.pixels, None);
            toff = match &ch.tlut {
                Some(tl) if !tl.is_empty() => put(&mut out, &mut placed, tl, None),
                _ => 0,
            };
            // height at field 4, width at field 5, mips at field 9
            fields[12..14].copy_from_slice(&u16::try_from(ch.height)?.to_be_bytes());
            fields[14..16].copy_from_slice(&u16::try_from(ch.width)?.to_be_bytes());
            fields[26] = u8::try_from(ch.mips)?;
        } else {
            let mut size = 0usize;
            for (w, h) in level_dims(t) {
                size += gx::encoded_size(t.fmt, w, h)?;
            }
            let src = base + t.data_offset;
            doff = put(
                &mut out,
                &mut placed,
                span(data, src, (src + size).min(limit)),
                Some(t.data_offset),
            );
            toff = if t.tlut_count != 0 && t.tlut_offset != 0 {
                let tsrc = base + t.tlut_offset;
                let tsize = t.tlut_count * 2;
                put(
                    &mut out,
                    &mut placed,
                    span(data, tsrc, (tsrc + tsize).min(limit)),
                    Some(t.tlut_offset),
                )
            } else {
                0
            };
        }
        // data offset at field 2, palette offset at field 3
        fields[4..8].copy_from_slice(&u32::try_from(doff)?.to_be_bytes());
        fields[8..12].copy_from_slice(&u32::try_from(toff)?.to_be_bytes());
        let at = t.index * RECORD;
        if at + RECORD > out.len() {
            bail!("texture record {} does not fit the table", t.index);
        }
        out[at..at + RECORD].copy_from_slice(&fields);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn textures_are_added_at_the_end() {
        // one texture of 4 by 4 pixels
        let mut data = vec![0u8; 64];
        data[1] = 1;
        data[7] = 32;
        (data[13], data[15], data[27]) = (4, 4, 5);
        data[32..].fill(7);
        let texs = crate::formats::parse_texture_table(&data, 0);
        let new = NewTexture {
            width: 8,
            height: 16,
            format: 14,
            pixels: vec![9; 64],
        };
        let out = append_textures(&data, 0, &texs, &[new.clone(), new], None).unwrap();
        let all = crate::formats::parse_texture_table(&out, 0);
        assert_eq!(all.len(), 3);
        assert_eq!((all[0].data_offset, all[0].width, all[0].fmt), (96, 4, 5));
        assert_eq!(out[96..128], [7; 32]);
        let last = &all[2];
        assert_eq!(
            (last.width, last.height, last.fmt, last.mips),
            (8, 16, 14, 0)
        );
        assert_eq!(out[last.data_offset..], [9; 64]);

        // and taken away again
        let less = append_textures(&out, 0, &all[..1], &[], None).unwrap();
        assert_eq!(less, data);
    }

    #[test]
    fn a_section_listed_twice_stays_one() {
        // slots: header size, A, B, A again
        let mut data = vec![0u8; 96];
        for (k, v) in [16u32, 32, 64, 32].iter().enumerate() {
            data[k * 4..k * 4 + 4].copy_from_slice(&v.to_be_bytes());
        }
        let sec = |index, offset| Section {
            index,
            offset,
            size: 32,
            kind: "unknown",
            textures: Vec::new(),
            magic: 0,
        };
        let sections = [sec(0, 32), sec(1, 64), sec(2, 32)];
        for changed in [0, 2] {
            let new = HashMap::from([(changed, vec![7u8; 64])]);
            let out = rebuild_container(&data, &sections, &new).unwrap();
            let at = |k: usize| be_u32_at(&out, k * 4).unwrap() as usize;
            assert_eq!(at(1), at(3));
            assert_eq!(out[at(1)..at(1) + 64], [7u8; 64]);
            assert_eq!(out.len(), 32 + 64 + 32);
        }
    }
}
