//! Port of zzzzdat/png.py (PNG reading and resampling; writing goes through the png crate).
//!
//! `read_png` checks the chunks itself, as png.py does (IHDR, PLTE, tRNS,
//! interlace, colour type), then takes the unfiltered samples from the png
//! crate and converts them to RGBA8 with png.py's rules: samples scaled to
//! 8 bits, 16-bit samples keep their high byte, tRNS colour keys and palette
//! alpha.
//!
//! Interlaced (Adam7) PNGs are rejected, as in Python.

use anyhow::{anyhow, bail, Result};

const SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

/// A chunk body, cut short at the end of the file as Python's slice does.
fn chunk_body(data: &[u8], start: usize, len: usize) -> &[u8] {
    let s = start.min(data.len());
    let e = start.saturating_add(len).min(data.len());
    &data[s..e]
}

fn be_u32(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// Raw sample `idx` of a row at `depth` bits, unscaled. Sub-byte samples are
/// packed most significant bit first; 16-bit samples are big-endian.
fn raw_sample(row: &[u8], idx: usize, depth: u32) -> u32 {
    let at = |i: usize| u32::from(row.get(i).copied().unwrap_or(0));
    match depth {
        16 => (at(idx * 2) << 8) | at(idx * 2 + 1),
        8 => at(idx),
        _ => {
            let per = (8 / depth) as usize;
            let shift = 8 - depth * ((idx % per) as u32 + 1);
            (at(idx / per) >> shift) & ((1 << depth) - 1)
        }
    }
}

/// Row samples scaled to 8 bits (png.py `_samples`), `n` of them. Sub-byte
/// samples scale by `255 // (2^depth - 1)`; 16-bit samples keep the high byte.
fn samples(row: &[u8], n: usize, depth: u32) -> Vec<u8> {
    match depth {
        8 => (0..n).map(|i| row.get(i).copied().unwrap_or(0)).collect(),
        16 => (0..n)
            .map(|i| row.get(i * 2).copied().unwrap_or(0))
            .collect(),
        _ => {
            let scale = 255 / ((1u32 << depth) - 1);
            (0..n)
                .map(|i| (raw_sample(row, i, depth) * scale) as u8)
                .collect()
        }
    }
}

/// Decode a PNG to (width, height, RGBA8 bytes), as png.py's `read_png`.
pub fn read_png(data: &[u8]) -> Result<(usize, usize, Vec<u8>)> {
    if data.get(..8) != Some(SIGNATURE.as_slice()) {
        bail!("not a PNG file");
    }
    let mut pos = 8usize;
    let mut w = 0u32;
    let mut h = 0u32;
    let mut depth = 0u32;
    let mut ctype = 0u32;
    let mut interlace = 0u32;
    let mut palette: Vec<[u8; 4]> = Vec::new();
    let mut trns: &[u8] = &[];
    while pos + 8 <= data.len() {
        let ln = be_u32(data, pos) as usize;
        let tag = &data[pos + 4..pos + 8];
        let body = chunk_body(data, pos + 8, ln);
        pos = pos.saturating_add(12).saturating_add(ln);
        match tag {
            b"IHDR" => {
                if body.len() != 13 {
                    bail!("PNG IHDR chunk has the wrong length");
                }
                w = be_u32(body, 0);
                h = be_u32(body, 4);
                depth = u32::from(body[8]);
                ctype = u32::from(body[9]);
                interlace = u32::from(body[12]);
            }
            b"PLTE" => {
                palette = body
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .map(|c| [c[0], c[1], c[2], 255])
                    .collect();
            }
            b"tRNS" => trns = body,
            b"IEND" => break,
            _ => {}
        }
    }
    if w == 0 || h == 0 {
        bail!("PNG has no IHDR");
    }
    if interlace != 0 {
        bail!("interlaced (Adam7) PNGs are not supported; re-save without interlacing");
    }
    let channels: usize = match ctype {
        0 => 1,
        2 => 3,
        3 => 1,
        4 => 2,
        6 => 4,
        _ => bail!("unknown PNG colour type {ctype}"),
    };
    if !matches!(depth, 1 | 2 | 4 | 8 | 16) {
        bail!("unsupported PNG bit depth {depth}");
    }
    if ctype == 3 {
        for (entry, &a) in palette.iter_mut().zip(trns.iter()) {
            entry[3] = a;
        }
    }
    let w = w as usize;
    let h = h as usize;
    let stride = (w * channels * depth as usize).div_ceil(8);

    // colour key: the tRNS values, as big-endian u16 pairs
    let color_key: Vec<u32> = if !trns.is_empty() && (ctype == 0 || ctype == 2) {
        trns[..trns.len() / 2 * 2]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u32::from(u16::from_be_bytes([c[0], c[1]])))
            .collect()
    } else {
        Vec::new()
    };

    // the unfiltered rows, samples still at the file's bit depth
    let raw = decode_rows(data, h, stride)?;

    let mut out = vec![0u8; w * h * 4];
    for y in 0..h {
        let row = &raw[y * stride..(y + 1) * stride];
        let o = y * w * 4;
        // a pixel matches the colour key when its raw samples equal the key
        let key_match = |x: usize, ch: usize| -> bool {
            !color_key.is_empty()
                && color_key.len() >= ch
                && (0..ch).all(|c| raw_sample(row, x * ch + c, depth) == color_key[c])
        };
        match ctype {
            6 if depth == 8 => {
                out[o..o + w * 4].copy_from_slice(&row[..w * 4]);
            }
            6 => {
                let s = samples(row, w * 4, depth);
                out[o..o + w * 4].copy_from_slice(&s);
            }
            2 => {
                let s = samples(row, w * 3, depth);
                for x in 0..w {
                    let a = if key_match(x, 3) { 0 } else { 255 };
                    out[o + x * 4..o + x * 4 + 4].copy_from_slice(&[
                        s[x * 3],
                        s[x * 3 + 1],
                        s[x * 3 + 2],
                        a,
                    ]);
                }
            }
            0 => {
                let s = samples(row, w, depth);
                for x in 0..w {
                    let v = s[x];
                    let a = if key_match(x, 1) { 0 } else { 255 };
                    out[o + x * 4..o + x * 4 + 4].copy_from_slice(&[v, v, v, a]);
                }
            }
            4 => {
                let s = samples(row, w * 2, depth);
                for x in 0..w {
                    let v = s[x * 2];
                    let a = s[x * 2 + 1];
                    out[o + x * 4..o + x * 4 + 4].copy_from_slice(&[v, v, v, a]);
                }
            }
            _ => {
                // palette: the raw index, unscaled
                for x in 0..w {
                    let i = raw_sample(row, x, depth) as usize;
                    let px = palette.get(i).copied().unwrap_or([0, 0, 0, 255]);
                    out[o + x * 4..o + x * 4 + 4].copy_from_slice(&px);
                }
            }
        }
    }
    Ok((w, h, out))
}

/// The unfiltered image rows (`stride` bytes each) from the png crate, with
/// samples left at the file's bit depth.
fn decode_rows(data: &[u8], h: usize, stride: usize) -> Result<Vec<u8>> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(data));
    decoder.set_transformations(png::Transformations::IDENTITY);
    decoder.ignore_checksums(true);
    decoder.set_limits(png::Limits { bytes: usize::MAX });
    let mut reader = decoder
        .read_info()
        .map_err(|e| anyhow!("PNG image data is unreadable: {e}"))?;
    // far past any texture: a tiny file can claim gigabytes
    let size = reader
        .output_buffer_size()
        .filter(|&n| n <= 1 << 30)
        .ok_or_else(|| anyhow!("PNG image is too large"))?;
    let mut buf = vec![0u8; size];
    reader
        .next_frame(&mut buf)
        .map_err(|e| anyhow!("PNG image data is unreadable: {e}"))?;
    let need = stride
        .checked_mul(h)
        .ok_or_else(|| anyhow!("PNG image is too large"))?;
    if buf.len() < need {
        bail!("PNG image data is truncated");
    }
    buf.truncate(need);
    Ok(buf)
}

/// Resample to nw x nh: area-averaging when shrinking, bilinear when growing.
/// Errors when `rgba` is shorter than w * h * 4 (Python raises IndexError).
pub fn resize(rgba: &[u8], w: usize, h: usize, nw: usize, nh: usize) -> Result<Vec<u8>> {
    if (w, h) == (nw, nh) {
        return Ok(rgba.to_vec());
    }
    if nw == 0 || nh == 0 {
        return Ok(Vec::new());
    }
    if w == 0 || h == 0 {
        bail!("cannot resize an empty image");
    }
    let need = w
        .checked_mul(h)
        .and_then(|v| v.checked_mul(4))
        .ok_or_else(|| anyhow!("image is too large"))?;
    if rgba.len() < need {
        bail!("image data is shorter than {w}x{h} RGBA");
    }
    let out_len = nw
        .checked_mul(nh)
        .and_then(|v| v.checked_mul(4))
        .ok_or_else(|| anyhow!("image is too large"))?;
    let mut out = vec![0u8; out_len];
    if nw <= w && nh <= h {
        for y in 0..nh {
            let y0 = y * h / nh;
            let y1 = (y * h / nh + 1).max((y + 1) * h / nh);
            for x in 0..nw {
                let x0 = x * w / nw;
                let x1 = (x * w / nw + 1).max((x + 1) * w / nw);
                let mut sum = [0usize; 4];
                let n = (y1 - y0) * (x1 - x0);
                for yy in y0..y1 {
                    let base = (yy * w + x0) * 4;
                    for xx in 0..(x1 - x0) {
                        let i = base + xx * 4;
                        for (c, s) in sum.iter_mut().enumerate() {
                            *s += usize::from(rgba[i + c]);
                        }
                    }
                }
                let o = (y * nw + x) * 4;
                for (c, s) in sum.iter().enumerate() {
                    out[o + c] = (s / n) as u8;
                }
            }
        }
        return Ok(out);
    }
    for y in 0..nh {
        let fy = (y as f64 + 0.5) * h as f64 / nh as f64 - 0.5;
        let y0 = (fy as i64).clamp(0, h as i64 - 1) as usize;
        let y1 = (y0 + 1).min(h - 1);
        let ty = (fy - y0 as f64).clamp(0.0, 1.0);
        for x in 0..nw {
            let fx = (x as f64 + 0.5) * w as f64 / nw as f64 - 0.5;
            let x0 = (fx as i64).clamp(0, w as i64 - 1) as usize;
            let x1 = (x0 + 1).min(w - 1);
            let tx = (fx - x0 as f64).clamp(0.0, 1.0);
            let o = (y * nw + x) * 4;
            for c in 0..4 {
                let p00 = i64::from(rgba[(y0 * w + x0) * 4 + c]);
                let p10 = i64::from(rgba[(y0 * w + x1) * 4 + c]);
                let p01 = i64::from(rgba[(y1 * w + x0) * 4 + c]);
                let p11 = i64::from(rgba[(y1 * w + x1) * 4 + c]);
                let top = p00 as f64 + (p10 - p00) as f64 * tx;
                let bot = p01 as f64 + (p11 - p01) as f64 * tx;
                out[o + c] = (top + (bot - top) * ty + 0.5) as u8;
            }
        }
    }
    Ok(out)
}

/// Next mip level: 2x2 box filter (dimensions halve, never below 1).
pub fn halve(rgba: &[u8], w: usize, h: usize) -> Result<(Vec<u8>, usize, usize)> {
    let nw = (w / 2).max(1);
    let nh = (h / 2).max(1);
    Ok((resize(rgba, w, h, nw, nh)?, nw, nh))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(w: usize, h: usize, seed: u64) -> Vec<u8> {
        let mut s = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        (0..w * h * 4)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 7;
                s ^= s << 17;
                (s >> 24) as u8
            })
            .collect()
    }

    #[test]
    fn png_round_trip_and_resize() {
        let (w, h) = (13, 7);
        let img = noise(w, h, 1);
        let png = crate::gx::to_png(w, h, &img).unwrap();
        assert_eq!(read_png(&png).unwrap(), (w, h, img.clone()));
        assert!(read_png(b"not a png").is_err());
        assert!(read_png(&png[..png.len() / 2]).is_err());

        let small = resize(&img, w, h, 5, 3).unwrap();
        assert_eq!(small.len(), 5 * 3 * 4);
        let big = resize(&img, w, h, 20, 20).unwrap();
        assert_eq!(big.len(), 20 * 20 * 4);
        let flat: Vec<u8> = [7u8, 8, 9, 10].repeat(w * h);
        assert_eq!(
            resize(&flat, w, h, 3, 40).unwrap(),
            [7u8, 8, 9, 10].repeat(120)
        );
        let (m, mw, mh) = halve(&img, w, h).unwrap();
        assert_eq!((mw, mh), (6, 3));
        assert_eq!(m.len(), 6 * 3 * 4);
    }

    #[test]
    fn short_image_data_is_an_error() {
        assert!(resize(&[0; 8], 2, 2, 1, 1).is_err());
        assert!(resize(&[], 0, 0, 1, 1).is_err());
    }
}
