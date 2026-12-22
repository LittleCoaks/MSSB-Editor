//! Port of zzzzdat/texedit.py.
//!
//! Replace one texture inside an entry's decompressed bytes.
//!
//! The new image is written *in place* by default: same width, height, GX
//! format, mip count and palette size as the original, so every offset in the
//! texture table and in the sections around it stays valid. With `resize` the
//! texture takes the image's own size instead and the table and container are
//! rebuilt around it (see `rebase`). Anything else in the file is untouched,
//! which keeps this safe for the shared-data and odd-padding layouts seen in
//! the archive (some records point at the same pixels, some tables leave
//! gaps). The image is resampled to the original size when it differs; mip
//! levels are regenerated with a box filter.

use std::collections::HashMap;

use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};

use crate::formats::{FileInfo, Section, Texture};
use crate::gx::{self, Rgba};
use crate::{image, rebase};

/// Pixel data for every level, the TLUT bytes (if any), the summary and the pixel size.
pub type EncodedTexture = (Vec<u8>, Option<Vec<u8>>, Replaced, usize);

/// What a replacement wrote, as the editor reports it.
#[derive(Debug, Clone, PartialEq)]
pub struct Replaced {
    /// index into `FileInfo::all_textures()`
    pub n: usize,
    pub width: usize,
    pub height: usize,
    pub fmt: String,
    /// base level plus mips
    pub levels: usize,
    /// the image's size before any resampling
    pub source_size: (usize, usize),
    pub resized: bool,
    /// colours used, 0 for direct formats
    pub palette: usize,
    /// bytes of the encoding the table has no room for (see `reserved_span`)
    pub truncated: usize,
}

impl Replaced {
    /// The same keys as Python's `Replaced.as_dict`.
    pub fn as_dict(&self) -> Value {
        json!({
            "n": self.n,
            "width": self.width,
            "height": self.height,
            "fmt": self.fmt,
            "levels": self.levels,
            "source_width": self.source_size.0,
            "source_height": self.source_size.1,
            "resized": self.resized,
            "palette": self.palette,
            "truncated": self.truncated,
        })
    }
}

/// (w, h) of the base level and each mip level stored after it.
pub fn level_dims(t: &Texture) -> Vec<(usize, usize)> {
    let mut dims = Vec::new();
    let (mut w, mut h) = (t.width, t.height);
    for _ in 0..=t.mips {
        dims.push((w, h));
        w = (w / 2).max(1);
        h = (h / 2).max(1);
    }
    dims
}

/// How many bytes the file reserves from relative offset `at` in this
/// texture's table before the next record's data or palette starts. Some
/// tables allocate less than the block-rounded size (the last block row of
/// an odd-sized C8 image overlaps the next texture), so writes are capped.
///
/// Signed: the Python can go negative when a table runs past its section.
pub fn reserved_span(fi: &FileInfo, sec: Option<&Section>, t: &Texture, at: usize) -> i64 {
    let siblings: &[Texture] = match sec {
        Some(s) => &s.textures,
        None => &fi.textures,
    };
    let mut nxt: Option<usize> = None;
    for s in siblings {
        for o in [s.data_offset, s.tlut_offset] {
            if o > at && (o != s.tlut_offset || s.tlut_count != 0) {
                nxt = Some(nxt.map_or(o, |m| m.min(o)));
            }
        }
    }
    let end = sec.map(|s| (s.offset + s.size) as i64);
    match nxt {
        None => match end {
            Some(e) => e - t.base as i64 - at as i64,
            None => 1i64 << 31,
        },
        Some(limit) => limit as i64 - at as i64,
    }
}

/// Encode an RGBA image for texture record `t`: (pixel data for every
/// level, TLUT bytes or None, summary, size of the pixel data).
pub fn encode_texture(t: &Texture, rgba: &[u8], w: usize, h: usize) -> Result<EncodedTexture> {
    let resized = (w, h) != (t.width, t.height);
    let src = (w, h);
    let (mut pix, mut w, mut h) = (rgba.to_vec(), w, h);
    if resized {
        pix = image::resize(rgba, w, h, t.width, t.height)?;
        w = t.width;
        h = t.height;
    }
    let mut tlut = None;
    let mut pal: Option<Vec<Rgba>> = None;
    if matches!(t.fmt, gx::GX_TF_C4 | gx::GX_TF_C8 | gx::GX_TF_C14X2) {
        if t.tlut_count == 0 || t.tlut_offset == 0 {
            bail!("this palette texture has no palette to write");
        }
        let p = gx::make_palette(&pix, t.fmt, t.tlut_fmt, t.tlut_count)?;
        tlut = Some(gx::encode_tlut(&p, t.tlut_fmt, t.tlut_count)?);
        pal = Some(p);
    }
    let mut out: Vec<u8> = Vec::new();
    let (mut lw, mut lh) = (w, h);
    let mut level = pix;
    for (i, (dw, dh)) in level_dims(t).into_iter().enumerate() {
        if i > 0 {
            let (next, nw, nh) = image::halve(&level, lw, lh)?;
            level = next;
            lw = nw;
            lh = nh;
            if (lw, lh) != (dw, dh) {
                level = image::resize(&level, lw, lh, dw, dh)?;
                lw = dw;
                lh = dh;
            }
        }
        out.extend(gx::encode(t.fmt, dw, dh, &level, pal.as_deref())?);
    }
    let size = out.len();
    let palette = pal.as_ref().map_or(0, |p| p.len());
    let info = Replaced {
        n: 0,
        width: t.width,
        height: t.height,
        fmt: t.fmt_name(),
        levels: t.mips as usize + 1,
        source_size: src,
        resized,
        palette,
        truncated: 0,
    };
    Ok((out, tlut, info, size))
}

/// The entry's bytes with texture `n` (index into `fi.all_textures()`)
/// replaced by `image` (a PNG file). In place by default (the image is
/// resampled to the record's size); with `resize` the texture takes the
/// image's size and the file is rebuilt around it (`rebase`), which may make
/// it longer. `n` is signed so a negative index is refused, as in Python.
pub fn replace_texture(
    data: &[u8],
    fi: &FileInfo,
    n: i64,
    image_png: &[u8],
    resize: bool,
) -> Result<(Vec<u8>, Replaced)> {
    let texs = fi.all_textures();
    if n < 0 || n as usize >= texs.len() {
        bail!("no texture {n} (the file has {})", texs.len());
    }
    let n = n as usize;
    let (sec, t) = texs[n];
    let (w, h, rgba) = image::read_png(image_png).map_err(|e| anyhow!("{e}"))?;
    if resize && (w, h) != (t.width, t.height) {
        return replace_resized(data, fi, n, sec, t, &rgba, w, h);
    }
    let (pixels, tlut, mut info, size) = encode_texture(t, &rgba, w, h)?;
    info.n = n;
    let start = t.abs_data_offset() as i64;
    let room = (size as i64)
        .min(reserved_span(fi, sec, t, t.data_offset))
        .min(data.len() as i64 - start);
    if room <= 0 {
        bail!("texture data runs past the end of the file");
    }
    let room = room as usize;
    info.truncated = size - room;
    let mut out = data.to_vec();
    let start = start as usize;
    out[start..start + room].copy_from_slice(&pixels[..room]);
    if let Some(tlut) = tlut {
        let ts = (t.base + t.tlut_offset) as i64;
        let troom = (tlut.len() as i64)
            .min(reserved_span(fi, sec, t, t.tlut_offset))
            .min(data.len() as i64 - ts);
        if troom <= 0 {
            bail!("palette runs past the end of the file");
        }
        let troom = troom as usize;
        let ts = ts as usize;
        out[ts..ts + troom].copy_from_slice(&tlut[..troom]);
    }
    Ok((out, info))
}

#[allow(clippy::too_many_arguments)]
fn replace_resized(
    data: &[u8],
    fi: &FileInfo,
    n: usize,
    sec: Option<&Section>,
    t: &Texture,
    rgba: &[u8],
    w: usize,
    h: usize,
) -> Result<(Vec<u8>, Replaced)> {
    if !((1..=1024).contains(&w) && (1..=1024).contains(&h)) {
        bail!("texture sizes must be 1 to 1024 pixels a side");
    }
    // keep as many mip levels as the new size supports
    let mut mips = t.mips;
    while (mips != 0 && w.checked_shr(mips).unwrap_or(0) < 1)
        || (mips != 0 && h.checked_shr(mips).unwrap_or(0) < 1)
    {
        mips -= 1;
    }
    let mut nt = t.clone();
    nt.width = w;
    nt.height = h;
    nt.mips = mips;
    let (pixels, tlut, mut info, _size) = encode_texture(&nt, rgba, w, h)?;
    info.n = n;
    let change = rebase::TextureChange {
        width: w,
        height: h,
        pixels,
        tlut,
        mips,
    };
    let mut changes = HashMap::new();
    changes.insert(t.index, change);
    match sec {
        // a bare texture table: the file is the table
        None => {
            let table = rebase::rebuild_texture_table(data, 0, &fi.textures, &changes, None)?;
            Ok((table, info))
        }
        Some(s) => {
            let table = rebase::rebuild_texture_table(
                data,
                s.offset,
                &s.textures,
                &changes,
                Some(s.offset + s.size),
            )?;
            let mut replaced = HashMap::new();
            replaced.insert(s.index, table);
            let out = rebase::rebuild_container(data, &fi.sections, &replaced)?;
            Ok((out, info))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formats;

    fn noise(w: usize, h: usize, seed: u64) -> Vec<u8> {
        // a small LCG: any fixed pseudo-random bytes will do
        let mut s = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (0..w * h * 4)
            .map(|_| {
                s = s
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                (s >> 33) as u8
            })
            .collect()
    }

    fn gradient(w: usize, h: usize) -> Vec<u8> {
        let mut out = Vec::new();
        for y in 0..h {
            for x in 0..w {
                out.extend_from_slice(&[
                    (x * 255 / (w.max(2) - 1)) as u8,
                    (y * 255 / (h.max(2) - 1)) as u8,
                    128,
                    255,
                ]);
            }
        }
        out
    }

    /// A standalone texture table: (w, h, fmt, mips, tlut_fmt, tlut_count) per record.
    fn texture_file(entries: &[(usize, usize, u32, u32, u32, usize)]) -> Vec<u8> {
        let n = entries.len();
        let mut table = vec![0u8; 0x20 * n];
        let mut body: Vec<u8> = Vec::new();
        let base = 0x20 * n;
        for (i, &(w, h, fmt, mips, tf, tc)) in entries.iter().enumerate() {
            let mut toff = 0;
            if tc != 0 {
                toff = base + body.len();
                body.extend(std::iter::repeat_n(0, tc * 2));
            }
            let doff = base + body.len();
            let (mut lw, mut lh) = (w, h);
            for _ in 0..=mips {
                body.extend(std::iter::repeat_n(
                    0,
                    gx::encoded_size(fmt, lw, lh).unwrap(),
                ));
                lw = (lw / 2).max(1);
                lh = (lh / 2).max(1);
            }
            while !body.len().is_multiple_of(32) {
                body.push(0);
            }
            let rec = &mut table[i * 0x20..(i + 1) * 0x20];
            let count = if i == 0 { n as u16 } else { 0 };
            rec[0..2].copy_from_slice(&count.to_be_bytes());
            rec[4..8].copy_from_slice(&(doff as u32).to_be_bytes());
            rec[8..12].copy_from_slice(&(toff as u32).to_be_bytes());
            rec[12..14].copy_from_slice(&(h as u16).to_be_bytes());
            rec[14..16].copy_from_slice(&(w as u16).to_be_bytes());
            rec[16..20].copy_from_slice(&[1, 1, 1, 1]);
            rec[26] = mips as u8;
            rec[27] = fmt as u8;
            rec[28..30].copy_from_slice(&(tc as u16).to_be_bytes());
            rec[30] = tf as u8;
        }
        table.extend_from_slice(&body);
        table
    }

    /// A section container: a 0x20-byte header of u32 section offsets, then 32-aligned sections.
    fn container(sections: &[Vec<u8>]) -> Vec<u8> {
        let mut out = vec![0u8; 0x20];
        let mut offs = Vec::new();
        for blob in sections {
            while !out.len().is_multiple_of(32) {
                out.push(0);
            }
            offs.push(out.len());
            out.extend_from_slice(blob);
        }
        for (i, o) in offs.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&(*o as u32).to_be_bytes());
        }
        out
    }

    fn mean_err(a: &[u8], b: &[u8]) -> f64 {
        a.iter()
            .zip(b)
            .map(|(x, y)| (*x as i64 - *y as i64).unsigned_abs() as f64)
            .sum::<f64>()
            / a.len() as f64
    }

    #[test]
    fn replace_texture_in_place() {
        let data = texture_file(&[
            (16, 8, 14, 2, 0, 0),
            (8, 8, 9, 0, 2, 256),
            (4, 4, 6, 0, 0, 0),
        ]);
        let fi = formats::identify(&data).unwrap();
        assert_eq!(fi.kind, "textures");
        assert_eq!(fi.textures.len(), 3);
        let img = gradient(16, 8);
        let (new, info) =
            replace_texture(&data, &fi, 0, &gx::to_png(16, 8, &img).unwrap(), false).unwrap();
        assert_eq!(new.len(), data.len());
        assert_eq!(info.levels, 3);
        assert!(!info.resized);
        let fi2 = formats::identify(&new).unwrap();
        let shape = |f: &FileInfo| {
            f.textures
                .iter()
                .map(|t| (t.width, t.height, t.fmt))
                .collect::<Vec<_>>()
        };
        assert_eq!(shape(&fi2), shape(&fi));
        let dec = fi2.textures[0].decode_rgba(&new).unwrap();
        assert!(mean_err(&img, &dec) < 6.0);
        // bytes outside the texture's own span are untouched
        let t = &fi.textures[0];
        let span: usize = level_dims(t)
            .iter()
            .map(|&(w, h)| gx::encoded_size(14, w, h).unwrap())
            .sum();
        assert_eq!(new[..t.abs_data_offset()], data[..t.abs_data_offset()]);
        assert_eq!(
            new[t.abs_data_offset() + span..],
            data[t.abs_data_offset() + span..]
        );
        // palette texture: exact for a 4-colour image, TLUT written, sized image resampled
        let cols: [[u8; 4]; 4] = [
            [255, 0, 0, 255],
            [0, 255, 0, 255],
            [0, 0, 255, 255],
            [0, 0, 0, 0],
        ];
        let few: Vec<u8> = (0..64).flat_map(|i| cols[i % 4]).collect();
        let (new2, info2) =
            replace_texture(&data, &fi, 1, &gx::to_png(8, 8, &few).unwrap(), false).unwrap();
        assert_eq!(info2.palette, 4);
        assert_eq!(
            formats::identify(&new2).unwrap().textures[1]
                .decode_rgba(&new2)
                .unwrap(),
            few
        );
        let (new3, info3) = replace_texture(
            &data,
            &fi,
            2,
            &gx::to_png(9, 3, &noise(9, 3, 1)).unwrap(),
            false,
        )
        .unwrap();
        assert!(info3.resized && info3.source_size == (9, 3));
        assert_eq!(new3.len(), data.len());
        // refusals
        assert!(replace_texture(
            &data,
            &fi,
            7,
            &gx::to_png(1, 1, &[0, 0, 0, 0]).unwrap(),
            false
        )
        .is_err());
        assert!(replace_texture(
            &data,
            &fi,
            -1,
            &gx::to_png(1, 1, &[0, 0, 0, 0]).unwrap(),
            false
        )
        .is_err());
        assert!(replace_texture(&data, &fi, 0, b"junk", false).is_err());
    }

    #[test]
    fn resize_texture_rebuilds_table_and_container() {
        let table = texture_file(&[
            (16, 8, 14, 2, 0, 0),
            (8, 8, 9, 0, 2, 256),
            (4, 4, 6, 0, 0, 0),
        ]);
        let fi = formats::identify(&table).unwrap();
        let img = gradient(32, 32);
        let (new, info) =
            replace_texture(&table, &fi, 0, &gx::to_png(32, 32, &img).unwrap(), true).unwrap();
        assert_eq!((info.width, info.height), (32, 32));
        assert!(!info.resized);
        assert!(new.len() > table.len());
        let fi2 = formats::identify(&new).unwrap();
        assert_eq!(fi2.kind, "textures");
        let sizes: Vec<(usize, usize)> = fi2.textures.iter().map(|t| (t.width, t.height)).collect();
        assert_eq!(sizes, vec![(32, 32), (8, 8), (4, 4)]);
        let dec = fi2.textures[0].decode_rgba(&new).unwrap();
        assert!(mean_err(&img, &dec) < 6.0);
        // the untouched textures keep their pixels and palette
        assert_eq!(
            fi2.textures[1].decode_rgba(&new).unwrap(),
            fi.textures[1].decode_rgba(&table).unwrap()
        );
        assert_eq!(fi2.textures[1].tlut_count, 256);
        assert_ne!(fi2.textures[1].tlut_offset, 0);

        // inside a container with a section after the textures: the trailing section slides and stays intact
        let trailer: Vec<u8> = (0..256 * 3).map(|i| (i % 256) as u8).collect();
        let cont = container(&[table.clone(), trailer.clone()]);
        let fic = formats::identify(&cont).unwrap();
        assert_eq!(fic.kind, "container");
        assert_eq!(fic.sections.len(), 2);
        assert!(!fic.sections[0].textures.is_empty());
        let (new2, _) = replace_texture(
            &cont,
            &fic,
            0,
            &gx::to_png(64, 16, &gradient(64, 16)).unwrap(),
            true,
        )
        .unwrap();
        let fic2 = formats::identify(&new2).unwrap();
        assert_eq!(fic2.sections.len(), 2);
        assert_eq!(fic2.sections[0].textures[0].width, 64);
        let s1 = &fic2.sections[1];
        assert_eq!(new2[s1.offset..s1.offset + trailer.len()], trailer[..]);
        assert_eq!(s1.offset % 32, 0);
        // header slot order is kept
        assert_eq!(u32::from_be_bytes(new2[0..4].try_into().unwrap()), 0x20);
        // smaller than before also works and the same-size case stays in place
        let (new3, _) = replace_texture(
            &cont,
            &fic,
            0,
            &gx::to_png(8, 4, &gradient(8, 4)).unwrap(),
            true,
        )
        .unwrap();
        assert_eq!(
            formats::identify(&new3).unwrap().sections[0].textures[0].width,
            8
        );
        let (same, _) = replace_texture(
            &cont,
            &fic,
            0,
            &gx::to_png(16, 8, &gradient(16, 8)).unwrap(),
            true,
        )
        .unwrap();
        assert_eq!(same.len(), cont.len());
    }

    #[test]
    fn oversize_resize_is_refused() {
        let table = texture_file(&[(4, 4, 6, 0, 0, 0)]);
        let fi = formats::identify(&table).unwrap();
        // without resize the image is resampled, so any size is fine
        assert!(replace_texture(
            &table,
            &fi,
            0,
            &gx::to_png(1025, 2, &noise(1025, 2, 3)).unwrap(),
            false
        )
        .is_ok());
        assert!(replace_texture(
            &table,
            &fi,
            0,
            &gx::to_png(1025, 2, &noise(1025, 2, 3)).unwrap(),
            true
        )
        .is_err());
    }
}
