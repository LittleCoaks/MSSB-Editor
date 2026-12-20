//! Port of zzzzdat/gx.py.
//!
//! GameCube GX texture decoding to RGBA8, the encoders for the same formats,
//! and a PNG writer. Palette formats need a TLUT (a list of RGBA entries).
//!
//! Pixels are `[u8; 4]` (r, g, b, a). Sizes are `usize` and format numbers are
//! `u32`. Every function returns an error where the Python raises (unknown
//! format, short TLUT, and so on).

use anyhow::{anyhow, bail, Result};
use std::collections::HashMap;

/// One RGBA8 pixel.
pub type Rgba = [u8; 4];

pub const GX_TF_I4: u32 = 0;
pub const GX_TF_I8: u32 = 1;
pub const GX_TF_IA4: u32 = 2;
pub const GX_TF_IA8: u32 = 3;
pub const GX_TF_RGB565: u32 = 4;
pub const GX_TF_RGB5A3: u32 = 5;
pub const GX_TF_RGBA8: u32 = 6;
pub const GX_TF_C4: u32 = 8;
pub const GX_TF_C8: u32 = 9;
pub const GX_TF_C14X2: u32 = 10;
pub const GX_TF_CMPR: u32 = 14;

/// The format names, in the order of the Python dict.
pub const FORMAT_NAMES: [(u32, &str); 11] = [
    (0, "I4"),
    (1, "I8"),
    (2, "IA4"),
    (3, "IA8"),
    (4, "RGB565"),
    (5, "RGB5A3"),
    (6, "RGBA8"),
    (8, "C4"),
    (9, "C8"),
    (10, "C14X2"),
    (14, "CMPR"),
];

pub const GX_TL_IA8: u32 = 0;
pub const GX_TL_RGB565: u32 = 1;
pub const GX_TL_RGB5A3: u32 = 2;

/// The name of a format number, as `FORMAT_NAMES.get` gives it.
pub fn format_name(fmt: u32) -> Option<&'static str> {
    FORMAT_NAMES
        .iter()
        .find(|(f, _)| *f == fmt)
        .map(|(_, n)| *n)
}

/// (block width, block height, bits per pixel)
fn block(fmt: u32) -> Option<(usize, usize, usize)> {
    Some(match fmt {
        0 => (8, 8, 4),
        1 => (8, 4, 8),
        2 => (8, 4, 8),
        3 => (4, 4, 16),
        4 => (4, 4, 16),
        5 => (4, 4, 16),
        6 => (4, 4, 32),
        8 => (8, 8, 4),
        9 => (8, 4, 8),
        10 => (4, 4, 16),
        14 => (8, 8, 4),
        _ => return None,
    })
}

fn unknown_format(fmt: u32) -> anyhow::Error {
    anyhow!("unsupported texture format {fmt}")
}

fn overflow() -> anyhow::Error {
    anyhow!("texture size overflows")
}

/// A zeroed buffer, or an error when it cannot be allocated.
fn zeroed(n: usize) -> Result<Vec<u8>> {
    let mut v = Vec::new();
    v.try_reserve_exact(n)
        .map_err(|_| anyhow!("texture of {n} bytes is too large"))?;
    v.resize(n, 0);
    Ok(v)
}

/// Bytes a w x h image takes in format `fmt`.
pub fn encoded_size(fmt: u32, w: usize, h: usize) -> Result<usize> {
    let (bw, bh, bpp) = block(fmt).ok_or_else(|| unknown_format(fmt))?;
    let blocks = w
        .div_ceil(bw)
        .checked_mul(h.div_ceil(bh))
        .ok_or_else(overflow)?;
    blocks
        .checked_mul(bw)
        .and_then(|v| v.checked_mul(bh))
        .and_then(|v| v.checked_mul(bpp))
        .map(|v| v / 8)
        .ok_or_else(overflow)
}

fn rgb565(v: u32) -> Rgba {
    let r = (v >> 11) & 0x1F;
    let g = (v >> 5) & 0x3F;
    let b = v & 0x1F;
    [
        ((r << 3) | (r >> 2)) as u8,
        ((g << 2) | (g >> 4)) as u8,
        ((b << 3) | (b >> 2)) as u8,
        255,
    ]
}

fn rgb5a3(v: u32) -> Rgba {
    if v & 0x8000 != 0 {
        let r = (v >> 10) & 0x1F;
        let g = (v >> 5) & 0x1F;
        let b = v & 0x1F;
        [
            ((r << 3) | (r >> 2)) as u8,
            ((g << 3) | (g >> 2)) as u8,
            ((b << 3) | (b >> 2)) as u8,
            255,
        ]
    } else {
        let a = (v >> 12) & 7;
        let r = (v >> 8) & 0xF;
        let g = (v >> 4) & 0xF;
        let b = v & 0xF;
        [
            (r * 17) as u8,
            (g * 17) as u8,
            (b * 17) as u8,
            ((a << 5) | (a << 2) | (a >> 1)) as u8,
        ]
    }
}

fn ia8(v: u32) -> Rgba {
    let i = (v & 0xFF) as u8;
    [i, i, i, (v >> 8) as u8]
}

/// Read `count` TLUT entries of format `tlut_fmt` from the start of `data`.
/// The data must hold at least `count * 2` bytes.
pub fn decode_tlut(data: &[u8], tlut_fmt: u32, count: usize) -> Result<Vec<Rgba>> {
    let conv: fn(u32) -> Rgba = match tlut_fmt {
        GX_TL_IA8 => ia8,
        GX_TL_RGB565 => rgb565,
        GX_TL_RGB5A3 => rgb5a3,
        _ => bail!("unsupported TLUT format {tlut_fmt}"),
    };
    let need = count.checked_mul(2).ok_or_else(overflow)?;
    let bytes = data
        .get(..need)
        .ok_or_else(|| anyhow!("TLUT needs {need} bytes, have {}", data.len()))?;
    Ok(bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| conv(u32::from(u16::from_be_bytes([c[0], c[1]]))))
        .collect())
}

/// Palette entry `i`. Past the end of the palette (or with none), the index
/// is shown as a grey level.
fn pal(tlut: Option<&[Rgba]>, i: usize) -> Rgba {
    match tlut {
        Some(t) if i < t.len() => t[i],
        _ => {
            let v = ((i * 37) & 0xFF) as u8;
            [v, v, v, 255]
        }
    }
}

/// Byte `pos` of `data`, or zero past the end.
fn at(data: &[u8], pos: usize) -> u8 {
    data.get(pos).copied().unwrap_or(0)
}

/// Big-endian u16 at `pos`, zero-filled past the end.
fn be16(data: &[u8], pos: usize) -> u32 {
    u32::from(u16::from_be_bytes([at(data, pos), at(data, pos + 1)]))
}

fn put(out: &mut [u8], w: usize, h: usize, x: usize, y: usize, px: Rgba) {
    if x < w && y < h {
        let i = (y * w + x) * 4;
        out[i..i + 4].copy_from_slice(&px);
    }
}

/// Decode w x h pixels of format `fmt` to RGBA8 (w * h * 4 bytes). Missing
/// data is treated as zero.
pub fn decode(fmt: u32, w: usize, h: usize, data: &[u8], tlut: Option<&[Rgba]>) -> Result<Vec<u8>> {
    let (bw, bh, _) = block(fmt).ok_or_else(|| unknown_format(fmt))?;
    let need = encoded_size(fmt, w, h)?;
    let padded: Vec<u8>;
    let data: &[u8] = if data.len() < need {
        let mut v = data.to_vec();
        v.resize(need, 0);
        padded = v;
        &padded
    } else {
        data
    };
    let out_len = w
        .checked_mul(h)
        .and_then(|v| v.checked_mul(4))
        .ok_or_else(overflow)?;
    let mut out = zeroed(out_len)?;

    if fmt == GX_TF_CMPR {
        decode_cmpr(w, h, data, &mut out);
        return Ok(out);
    }

    let mut pos = 0usize;
    for by in (0..h).step_by(bh) {
        for bx in (0..w).step_by(bw) {
            match fmt {
                GX_TF_I4 => {
                    for yy in 0..bh {
                        for xx in (0..bw).step_by(2) {
                            let v = at(data, pos);
                            pos += 1;
                            let hi = (v >> 4) * 17;
                            let lo = (v & 0xF) * 17;
                            put(&mut out, w, h, bx + xx, by + yy, [hi, hi, hi, 255]);
                            put(&mut out, w, h, bx + xx + 1, by + yy, [lo, lo, lo, 255]);
                        }
                    }
                }
                GX_TF_I8 => {
                    for yy in 0..bh {
                        for xx in 0..bw {
                            let v = at(data, pos);
                            pos += 1;
                            put(&mut out, w, h, bx + xx, by + yy, [v, v, v, 255]);
                        }
                    }
                }
                GX_TF_IA4 => {
                    for yy in 0..bh {
                        for xx in 0..bw {
                            let v = at(data, pos);
                            pos += 1;
                            let i = (v & 0xF) * 17;
                            let a = (v >> 4) * 17;
                            put(&mut out, w, h, bx + xx, by + yy, [i, i, i, a]);
                        }
                    }
                }
                GX_TF_IA8 => {
                    for yy in 0..bh {
                        for xx in 0..bw {
                            let a = at(data, pos);
                            let i = at(data, pos + 1);
                            pos += 2;
                            put(&mut out, w, h, bx + xx, by + yy, [i, i, i, a]);
                        }
                    }
                }
                GX_TF_RGB565 => {
                    for yy in 0..bh {
                        for xx in 0..bw {
                            put(&mut out, w, h, bx + xx, by + yy, rgb565(be16(data, pos)));
                            pos += 2;
                        }
                    }
                }
                GX_TF_RGB5A3 => {
                    for yy in 0..bh {
                        for xx in 0..bw {
                            put(&mut out, w, h, bx + xx, by + yy, rgb5a3(be16(data, pos)));
                            pos += 2;
                        }
                    }
                }
                GX_TF_RGBA8 => {
                    // two 32-byte halves per block: AR then GB
                    let ar = pos;
                    let gb = pos + 32;
                    pos += 64;
                    for yy in 0..4 {
                        for xx in 0..4 {
                            let k = (yy * 4 + xx) * 2;
                            let px = [
                                at(data, ar + k + 1),
                                at(data, gb + k),
                                at(data, gb + k + 1),
                                at(data, ar + k),
                            ];
                            put(&mut out, w, h, bx + xx, by + yy, px);
                        }
                    }
                }
                GX_TF_C4 => {
                    for yy in 0..bh {
                        for xx in (0..bw).step_by(2) {
                            let v = usize::from(at(data, pos));
                            pos += 1;
                            put(&mut out, w, h, bx + xx, by + yy, pal(tlut, v >> 4));
                            put(&mut out, w, h, bx + xx + 1, by + yy, pal(tlut, v & 0xF));
                        }
                    }
                }
                GX_TF_C8 => {
                    for yy in 0..bh {
                        for xx in 0..bw {
                            let v = usize::from(at(data, pos));
                            pos += 1;
                            put(&mut out, w, h, bx + xx, by + yy, pal(tlut, v));
                        }
                    }
                }
                GX_TF_C14X2 => {
                    for yy in 0..bh {
                        for xx in 0..bw {
                            let v = (be16(data, pos) & 0x3FFF) as usize;
                            pos += 2;
                            put(&mut out, w, h, bx + xx, by + yy, pal(tlut, v));
                        }
                    }
                }
                _ => return Err(unknown_format(fmt)),
            }
        }
    }
    Ok(out)
}

/// `(a * wa + b * wb) / (wa + wb)` on 8-bit channels, as the Python integer
/// arithmetic does it.
fn mix8(a: u8, b: u8, wa: u32, wb: u32) -> u8 {
    ((wa * u32::from(a) + wb * u32::from(b)) / (wa + wb)) as u8
}

fn decode_cmpr(w: usize, h: usize, data: &[u8], out: &mut [u8]) {
    let mut pos = 0usize;
    for by in (0..h).step_by(8) {
        for bx in (0..w).step_by(8) {
            for sy in [0usize, 4] {
                for sx in [0usize, 4] {
                    let c0 = be16(data, pos);
                    let c1 = be16(data, pos + 2);
                    let bits = [
                        at(data, pos + 4),
                        at(data, pos + 5),
                        at(data, pos + 6),
                        at(data, pos + 7),
                    ];
                    pos += 8;
                    let p0 = rgb565(c0);
                    let p1 = rgb565(c1);
                    let (p2, p3) = if c0 > c1 {
                        (
                            [
                                mix8(p0[0], p1[0], 2, 1),
                                mix8(p0[1], p1[1], 2, 1),
                                mix8(p0[2], p1[2], 2, 1),
                                255,
                            ],
                            [
                                mix8(p0[0], p1[0], 1, 2),
                                mix8(p0[1], p1[1], 1, 2),
                                mix8(p0[2], p1[2], 1, 2),
                                255,
                            ],
                        )
                    } else {
                        (
                            [
                                mix8(p0[0], p1[0], 1, 1),
                                mix8(p0[1], p1[1], 1, 1),
                                mix8(p0[2], p1[2], 1, 1),
                                255,
                            ],
                            [0, 0, 0, 0],
                        )
                    };
                    let palette = [p0, p1, p2, p3];
                    for (yy, &row) in bits.iter().enumerate() {
                        for xx in 0..4 {
                            let x = bx + sx + xx;
                            let y = by + sy + yy;
                            if x < w && y < h {
                                let i = (y * w + x) * 4;
                                let idx = usize::from((row >> (6 - 2 * xx)) & 3);
                                out[i..i + 4].copy_from_slice(&palette[idx]);
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Encode a PNG (RGBA8, 8-bit) from w x h RGBA8 pixels. Extra bytes are
/// ignored; a short buffer is padded with zeros.
pub fn to_png(w: usize, h: usize, rgba: &[u8]) -> Result<Vec<u8>> {
    let need = w
        .checked_mul(h)
        .and_then(|v| v.checked_mul(4))
        .ok_or_else(overflow)?;
    let mut pixels = rgba[..need.min(rgba.len())].to_vec();
    pixels.resize(need, 0);
    let mut buf = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut buf, u32::try_from(w)?, u32::try_from(h)?);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header()?;
        writer.write_image_data(&pixels)?;
        writer.finish()?;
    }
    Ok(buf)
}

// --------------------------------------------------------------- compositing --
// The GeoPalette display states carry no blend mode (the whole game writes the
// same 0x1111 word), so how a texture wants compositing is read off its own
// pixels instead.

const BLEND_PARTIAL: f64 = 0.02; // share of half-clear pixels that makes a texture a real gradient rather than a cutout with soft edges
const MIN_PARTIAL: f64 = 0.005; // below this, stray part-alpha pixels are dithering, not a gradient
const FLAT_RGB: i64 = 32; // a colour that varies less than this carries no picture of its own
const ALPHA_RANGE: i64 = 64; // while an alpha that varies more than this does
const BLACK_LEVEL: i64 = 8; // 8-bit luminance of a pixel that is background, not paint
const BLACK_SHARE: f64 = 0.2; // of the image, for it to read as painted on a black ground
const DARK_LEVEL: i64 = 30;
const DARK_SHARE: f64 = 0.45; // a uniformly dark surface has no pure black, so it fails the first test

/// How a decoded texture wants compositing:
///
/// * `opaque` - every pixel solid (`white` when it is also blank, `beam` when a pale bright-to-dim gradient);
/// * `mask` - alpha is only ever 0 or 255, so a cutout (fences, nets, foliage);
/// * `alpha` - an overlay: nothing in it is solid, so there is no sensible
///   threshold to alpha-test against, and it has to be blended wherever it is
///   drawn. Wario Palace's stonework detail is a grey ramp whose alpha peaks at
///   182 and dips in the middle; testing it at half kept only the near-black
///   end and hung black shapes over the palace. Flat-coloured masks whose
///   picture is entirely in the alpha (shadow maps, glows) count too;
/// * `blend` - alpha has values in between, so a real gradient (the stadiums'
///   shadow and dirt overlays), which must not be alpha-tested into hard edges;
/// * `add` - solid, but paint on a black ground: what a decal laid over another
///   surface looks like when its black is meant to disappear (the infield scuff
///   marks, the outfield lettering, the shadows cast on the stands). The test
///   is the share of *pure* black rather than overall darkness, which is what
///   separates those from an evenly dark surface. Only meaningful where the
///   draw sits on another one, so `c3.to_glb` applies it to decals alone.
///
/// Errors when the length is not a whole number of pixels (Python raises
/// IndexError there).
pub fn composite_kind(rgba: &[u8]) -> Result<&'static str> {
    let n = rgba.len() / 4;
    if n == 0 {
        return Ok("opaque");
    }
    if !rgba.len().is_multiple_of(4) {
        bail!(
            "composite_kind needs whole RGBA pixels, got {} bytes",
            rgba.len()
        );
    }
    let mut partial = 0usize;
    let mut zero = 0usize;
    let mut dark = 0usize;
    let mut black = 0usize;
    let mut seen = 0usize;
    let mut pale = true; // no pixel with any real colour in it
    let mut lo = [255i64; 4];
    let mut hi = [0i64; 4];
    for px in rgba.as_chunks::<4>().0.iter() {
        let a = px[3];
        if a == 0 {
            zero += 1;
        } else if a != 255 {
            partial += 1;
        }
        let (r, g, b) = (i64::from(px[0]), i64::from(px[1]), i64::from(px[2]));
        let lum = (r * 299 + g * 587 + b * 114) / 1000;
        if lum < DARK_LEVEL {
            dark += 1;
            if lum < BLACK_LEVEL {
                black += 1;
            }
        }
        if pale && r.max(g).max(b) - r.min(g).min(b) > 40 {
            pale = false;
        }
        if a != 0 {
            // a fully clear pixel's colour is not part of the picture
            seen += 1;
            for c in 0..4 {
                let v = i64::from(px[c]);
                lo[c] = lo[c].min(v);
                hi[c] = hi[c].max(v);
            }
        }
    }
    let flat_rgb = (0..3).map(|c| hi[c] - lo[c]).max().unwrap_or(0);
    if seen > 0
        && partial as f64 > seen as f64 * MIN_PARTIAL
        && (hi[3] < 255 || (flat_rgb <= FLAT_RGB && hi[3] - lo[3] > ALPHA_RANGE))
    {
        return Ok("alpha");
    }
    if partial as f64 > n as f64 * BLEND_PARTIAL {
        return Ok("blend");
    }
    if zero > 0 {
        // a solid picture with clear pixels and only a sprinkling of half-clear
        // ones (the anti-aliased edge of a cutout; Heihachi's gi is 1.2%
        // partial): a cutout, not a gradient, or blending sinks the whole body
        // behind whatever else is translucent. The stadiums' real gradients
        // start at 2.4% partial.
        return Ok("mask");
    }
    // paint on black needs paint: an all-dark swatch (the Chain Chomp's body) is just a dark surface
    let max_rgb = hi[0].max(hi[1]).max(hi[2]);
    if black as f64 >= n as f64 * BLACK_SHARE
        && dark as f64 >= n as f64 * DARK_SHARE
        && max_rgb >= 16
    {
        return Ok("add");
    }
    if seen == n && partial == 0 && hi[0] >= 200 && pale {
        // white, or a pale gradient from bright to dim (`beam`): a light cone's texture
        return Ok(if lo[0] < 96 { "beam" } else { "white" });
    }
    Ok("opaque")
}

// ----------------------------------------------------------------- encoding --
// Encoders for every format above. Lossless formats round-trip exactly once the
// input has been quantised to the format's precision (decode(encode(x)) is a
// fixed point); CMPR is a small DXT1 compressor; palette formats build their
// TLUT with a median-cut quantiser.

fn to565(r: u32, g: u32, b: u32) -> u32 {
    ((r >> 3) << 11) | ((g >> 2) << 5) | (b >> 3)
}

fn to5a3(r: u32, g: u32, b: u32, a: u32) -> u32 {
    if a >> 5 == 7 {
        0x8000 | ((r >> 3) << 10) | ((g >> 3) << 5) | (b >> 3)
    } else {
        ((a >> 5) << 12) | ((r >> 4) << 8) | ((g >> 4) << 4) | (b >> 4)
    }
}

fn lum(r: u32, g: u32, b: u32) -> u32 {
    if r == g && g == b {
        r
    } else {
        (r * 77 + g * 151 + b * 28) >> 8
    }
}

fn to_ia8(r: u32, g: u32, b: u32, a: u32) -> u32 {
    (a << 8) | lum(r, g, b)
}

/// Channels of a pixel as u32: (r, g, b, a).
fn wide(px: Rgba) -> (u32, u32, u32, u32) {
    (
        u32::from(px[0]),
        u32::from(px[1]),
        u32::from(px[2]),
        u32::from(px[3]),
    )
}

/// Pack `count` palette entries (missing ones are zero).
pub fn encode_tlut(colors: &[Rgba], tlut_fmt: u32, count: usize) -> Result<Vec<u8>> {
    let conv: fn(Rgba) -> u32 = match tlut_fmt {
        GX_TL_IA8 => |c| {
            let (r, g, b, a) = wide(c);
            to_ia8(r, g, b, a)
        },
        GX_TL_RGB565 => |c| {
            let (r, g, b, _) = wide(c);
            to565(r, g, b)
        },
        GX_TL_RGB5A3 => |c| {
            let (r, g, b, a) = wide(c);
            to5a3(r, g, b, a)
        },
        _ => bail!("unsupported TLUT format {tlut_fmt}"),
    };
    let mut out = Vec::with_capacity(count.checked_mul(2).ok_or_else(overflow)?);
    for i in 0..count {
        let v = colors.get(i).map_or(0, |c| conv(*c));
        let v = u16::try_from(v).map_err(|_| anyhow!("TLUT value {v} does not fit in 16 bits"))?;
        out.extend_from_slice(&v.to_be_bytes());
    }
    Ok(out)
}

/// What a palette colour becomes after a round trip through the TLUT format.
fn tlut_quantise(c: Rgba, tlut_fmt: u32) -> Rgba {
    let (r, g, b, a) = wide(c);
    match tlut_fmt {
        GX_TL_IA8 => ia8(to_ia8(r, g, b, a)),
        GX_TL_RGB565 => rgb565(to565(r, g, b)),
        _ => rgb5a3(to5a3(r, g, b, a)),
    }
}

/// Median-cut palette of at most `n` colours (exact when the image has <= n).
pub fn quantise(rgba: &[u8], n: usize) -> Result<Vec<Rgba>> {
    if !rgba.len().is_multiple_of(4) {
        bail!("quantise needs whole RGBA pixels, got {} bytes", rgba.len());
    }
    // insertion-ordered histogram, as Python's dict keeps it
    let mut hist: Vec<(Rgba, usize)> = Vec::new();
    let mut index: HashMap<Rgba, usize> = HashMap::new();
    for px in rgba.as_chunks::<4>().0.iter() {
        let px: Rgba = [px[0], px[1], px[2], px[3]];
        match index.get(&px) {
            Some(&i) => hist[i].1 += 1,
            None => {
                index.insert(px, hist.len());
                hist.push((px, 1));
            }
        }
    }
    if hist.len() <= n {
        let mut sorted = hist;
        sorted.sort_by_key(|a| std::cmp::Reverse(a.1)); // stable: ties keep first-seen order
        return Ok(sorted.into_iter().map(|(c, _)| c).collect());
    }
    let mut boxes: Vec<Vec<(Rgba, usize)>> = vec![hist];
    while boxes.len() < n {
        let mut best: i64 = -1;
        let mut best_i: Option<usize> = None;
        let mut best_c = 0usize;
        for (i, bx) in boxes.iter().enumerate() {
            if bx.len() < 2 {
                continue;
            }
            for c in 0..4 {
                let lo = bx.iter().map(|(px, _)| px[c]).min().unwrap_or(0);
                let hi = bx.iter().map(|(px, _)| px[c]).max().unwrap_or(0);
                let mut span = i64::from(hi) - i64::from(lo);
                if c == 3 {
                    span *= 2;
                }
                if span > best {
                    best = span;
                    best_i = Some(i);
                    best_c = c;
                }
            }
        }
        let Some(bi) = best_i else { break };
        let mut bx = boxes.remove(bi);
        bx.sort_by_key(|kv| kv.0[best_c]); // stable, as Python's sort
        let total: usize = bx.iter().map(|(_, cnt)| cnt).sum();
        let mut acc = 0usize;
        let mut cut = 0usize;
        for (idx, (_, cnt)) in bx.iter().enumerate() {
            cut = idx;
            acc += cnt;
            if acc * 2 >= total {
                break;
            }
        }
        let cut = (cut + 1).max(1).min(bx.len() - 1);
        let right = bx.split_off(cut);
        boxes.push(bx);
        boxes.push(right);
    }
    let mut out = Vec::with_capacity(boxes.len());
    for bx in &boxes {
        let tot: usize = bx.iter().map(|(_, cnt)| cnt).sum();
        let mut col = [0u8; 4];
        for (c, slot) in col.iter_mut().enumerate() {
            let s: usize = bx.iter().map(|(px, cnt)| usize::from(px[c]) * cnt).sum();
            *slot = (s / tot) as u8;
        }
        out.push(col);
    }
    Ok(out)
}

/// Palette for a C4/C8/C14X2 image, already rounded to the TLUT format.
pub fn make_palette(rgba: &[u8], fmt: u32, tlut_fmt: u32, count: usize) -> Result<Vec<Rgba>> {
    let limit = match fmt {
        GX_TF_C4 => 16,
        GX_TF_C8 => 256,
        GX_TF_C14X2 => 16384,
        _ => return Err(unknown_format(fmt)),
    };
    let n = count.min(limit);
    let mut pal: Vec<Rgba> = Vec::new();
    for c in quantise(rgba, n)? {
        let q = tlut_quantise(c, tlut_fmt);
        if !pal.contains(&q) {
            pal.push(q);
        }
    }
    Ok(pal)
}

/// Nearest palette entry (first one at the least distance). The distance is
/// the squared RGB distance plus twice the squared alpha difference.
struct Nearest<'a> {
    pal: Option<&'a [Rgba]>,
    cache: HashMap<Rgba, usize>,
}

impl Nearest<'_> {
    fn index(&mut self, px: Rgba) -> Result<usize> {
        if let Some(&i) = self.cache.get(&px) {
            return Ok(i);
        }
        let pal = self
            .pal
            .ok_or_else(|| anyhow!("palette formats need a TLUT to encode into"))?;
        if pal.is_empty() {
            bail!("palette is empty");
        }
        let mut best = 0usize;
        let mut best_d = i64::MAX;
        for (k, p) in pal.iter().enumerate() {
            let d = sq_dist(*p, px);
            if d < best_d {
                best_d = d;
                best = k;
            }
        }
        self.cache.insert(px, best);
        Ok(best)
    }
}

/// Squared RGB distance plus twice the squared alpha difference.
fn sq_dist(p: Rgba, q: Rgba) -> i64 {
    let d = |i: usize| {
        let v = i64::from(p[i]) - i64::from(q[i]);
        v * v
    };
    d(0) + d(1) + d(2) + 2 * d(3)
}

/// Encode w x h RGBA8 pixels; the result has `encoded_size(fmt, w, h)` bytes.
/// Palette formats index into `tlut` (see `make_palette`).
pub fn encode(fmt: u32, w: usize, h: usize, rgba: &[u8], tlut: Option<&[Rgba]>) -> Result<Vec<u8>> {
    let (bw, bh, _) = block(fmt).ok_or_else(|| unknown_format(fmt))?;
    let need = w
        .checked_mul(h)
        .and_then(|v| v.checked_mul(4))
        .ok_or_else(overflow)?;
    let mut pixels = rgba.to_vec();
    if pixels.len() < need {
        pixels.resize(need, 0);
    }
    if fmt == GX_TF_CMPR {
        return Ok(encode_cmpr(w, h, &pixels));
    }
    let px = |x: usize, y: usize| -> Rgba {
        if x >= w || y >= h {
            return [0; 4];
        }
        let i = (y * w + x) * 4;
        [pixels[i], pixels[i + 1], pixels[i + 2], pixels[i + 3]]
    };
    let lum_of = |c: Rgba| {
        let (r, g, b, _) = wide(c);
        lum(r, g, b)
    };
    let mut nearest = Nearest {
        pal: tlut,
        cache: HashMap::new(),
    };
    let mut out: Vec<u8> = Vec::new();
    for by in (0..h).step_by(bh) {
        for bx in (0..w).step_by(bw) {
            match fmt {
                GX_TF_I4 => {
                    for yy in 0..bh {
                        for xx in (0..bw).step_by(2) {
                            let a = lum_of(px(bx + xx, by + yy)) >> 4;
                            let b = lum_of(px(bx + xx + 1, by + yy)) >> 4;
                            out.push(((a << 4) | b) as u8);
                        }
                    }
                }
                GX_TF_I8 => {
                    for yy in 0..bh {
                        for xx in 0..bw {
                            out.push(lum_of(px(bx + xx, by + yy)) as u8);
                        }
                    }
                }
                GX_TF_IA4 => {
                    for yy in 0..bh {
                        for xx in 0..bw {
                            let c = px(bx + xx, by + yy);
                            out.push((((u32::from(c[3]) >> 4) << 4) | (lum_of(c) >> 4)) as u8);
                        }
                    }
                }
                GX_TF_IA8 => {
                    for yy in 0..bh {
                        for xx in 0..bw {
                            let c = px(bx + xx, by + yy);
                            out.push(c[3]);
                            out.push(lum_of(c) as u8);
                        }
                    }
                }
                GX_TF_RGB565 => {
                    for yy in 0..bh {
                        for xx in 0..bw {
                            let (r, g, b, _) = wide(px(bx + xx, by + yy));
                            out.extend_from_slice(&(to565(r, g, b) as u16).to_be_bytes());
                        }
                    }
                }
                GX_TF_RGB5A3 => {
                    for yy in 0..bh {
                        for xx in 0..bw {
                            let (r, g, b, a) = wide(px(bx + xx, by + yy));
                            out.extend_from_slice(&(to5a3(r, g, b, a) as u16).to_be_bytes());
                        }
                    }
                }
                GX_TF_RGBA8 => {
                    let mut ar = [0u8; 32];
                    let mut gb = [0u8; 32];
                    for yy in 0..4 {
                        for xx in 0..4 {
                            let c = px(bx + xx, by + yy);
                            let k = (yy * 4 + xx) * 2;
                            ar[k] = c[3];
                            ar[k + 1] = c[0];
                            gb[k] = c[1];
                            gb[k + 1] = c[2];
                        }
                    }
                    out.extend_from_slice(&ar);
                    out.extend_from_slice(&gb);
                }
                GX_TF_C4 => {
                    for yy in 0..bh {
                        for xx in (0..bw).step_by(2) {
                            let a = nearest.index(px(bx + xx, by + yy))?;
                            let b = nearest.index(px(bx + xx + 1, by + yy))?;
                            let v = (a << 4) | b;
                            out.push(u8::try_from(v).map_err(|_| {
                                anyhow!("palette index {v} does not fit in a byte")
                            })?);
                        }
                    }
                }
                GX_TF_C8 => {
                    for yy in 0..bh {
                        for xx in 0..bw {
                            let v = nearest.index(px(bx + xx, by + yy))?;
                            out.push(u8::try_from(v).map_err(|_| {
                                anyhow!("palette index {v} does not fit in a byte")
                            })?);
                        }
                    }
                }
                GX_TF_C14X2 => {
                    for yy in 0..bh {
                        for xx in 0..bw {
                            let v = nearest.index(px(bx + xx, by + yy))?;
                            let v = u16::try_from(v).map_err(|_| {
                                anyhow!("palette index {v} does not fit in 16 bits")
                            })?;
                            out.extend_from_slice(&v.to_be_bytes());
                        }
                    }
                }
                _ => return Err(unknown_format(fmt)),
            }
        }
    }
    Ok(out)
}

fn encode_cmpr(w: usize, h: usize, rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for by in (0..h).step_by(8) {
        for bx in (0..w).step_by(8) {
            for sy in [0usize, 4] {
                for sx in [0usize, 4] {
                    let mut pix = [[0u8; 4]; 16];
                    for yy in 0..4 {
                        for xx in 0..4 {
                            let x = bx + sx + xx;
                            let y = by + sy + yy;
                            if x < w && y < h {
                                let i = (y * w + x) * 4;
                                pix[yy * 4 + xx] = [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]];
                            }
                        }
                    }
                    out.extend_from_slice(&dxt1_block(&pix));
                }
            }
        }
    }
    out
}

fn mix(p0: [i64; 3], p1: [i64; 3], a: i64, b: i64) -> [i64; 3] {
    std::array::from_fn(|k| (a * p0[k] + b * p1[k]) / (a + b))
}

/// RGB channels of an RGB565 value.
fn rgb_of565(c: i64) -> [i64; 3] {
    let p = rgb565(c as u32);
    [i64::from(p[0]), i64::from(p[1]), i64::from(p[2])]
}

/// One 4x4 DXT1 block. Any pixel with alpha < 128 makes it a 3-colour block
/// with index 3 = transparent (the decoder's c0 <= c1 mode).
fn dxt1_block(pix: &[Rgba; 16]) -> [u8; 8] {
    let alpha = pix.iter().any(|p| p[3] < 128);
    let opaque: Vec<[u8; 3]> = pix
        .iter()
        .filter(|p| p[3] >= 128)
        .map(|p| [p[0], p[1], p[2]])
        .collect();
    if opaque.is_empty() {
        return [0, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF];
    }
    let (mut c0, mut c1) = endpoints(&opaque);
    if alpha {
        if c0 > c1 {
            std::mem::swap(&mut c0, &mut c1);
        }
    } else if c0 == c1 {
        // 4-colour mode needs c0 > c1: nudge one endpoint by a unit of blue
        if c0 & 0x1F != 0 {
            c1 -= 1;
        } else {
            c0 += 1;
        }
    } else if c0 < c1 {
        std::mem::swap(&mut c0, &mut c1);
    }
    let p0 = rgb_of565(c0);
    let p1 = rgb_of565(c1);
    let (palette, n) = if c0 > c1 {
        ([p0, p1, mix(p0, p1, 2, 1), mix(p0, p1, 1, 2)], 4)
    } else {
        ([p0, p1, mix(p0, p1, 1, 1), [0, 0, 0]], 3)
    };
    let mut bits = [0u8; 4];
    for (i, p) in pix.iter().enumerate() {
        let idx = if alpha && p[3] < 128 {
            3
        } else {
            let target = [i64::from(p[0]), i64::from(p[1]), i64::from(p[2])];
            let mut best = 0usize;
            let mut best_d = i64::MAX;
            for (k, q) in palette.iter().enumerate().take(n) {
                let d: i64 = (0..3).map(|ch| (q[ch] - target[ch]).pow(2)).sum();
                if d < best_d {
                    best_d = d;
                    best = k;
                }
            }
            best
        };
        bits[i / 4] |= (idx as u8) << (6 - 2 * (i % 4));
    }
    let b0 = (c0 as u16).to_be_bytes();
    let b1 = (c1 as u16).to_be_bytes();
    [
        b0[0], b0[1], b1[0], b1[1], bits[0], bits[1], bits[2], bits[3],
    ]
}

/// Python's `sum()` over floats (CPython 3.12 and later): Neumaier
/// compensated summation. The PCA below needs its rounding to match.
fn py_sum(xs: impl Iterator<Item = f64>) -> f64 {
    let mut f = 0.0f64;
    let mut c = 0.0f64;
    for x in xs {
        let t = f + x;
        if f.abs() >= x.abs() {
            c += (f - t) + x;
        } else {
            c += (x - t) + f;
        }
        f = t;
    }
    if c != 0.0 && c.is_finite() {
        f += c;
    }
    f
}

/// Two RGB565 endpoints: the extremes along the block's principal colour
/// axis, refined by least squares against the indices they produce.
fn endpoints(cols: &[[u8; 3]]) -> (i64, i64) {
    let nf = cols.len() as f64;
    let mut mean = [0f64; 3];
    for (k, m) in mean.iter_mut().enumerate() {
        let s: i64 = cols.iter().map(|c| i64::from(c[k])).sum();
        *m = s as f64 / nf;
    }
    let mut cov = [[0f64; 3]; 3];
    for (i, row) in cov.iter_mut().enumerate() {
        for (j, cell) in row.iter_mut().enumerate() {
            *cell = py_sum(
                cols.iter()
                    .map(|c| (f64::from(c[i]) - mean[i]) * (f64::from(c[j]) - mean[j])),
            );
        }
    }
    let mut v = [1.0f64; 3];
    for _ in 0..6 {
        // power iteration for the dominant eigenvector
        let nv: [f64; 3] = std::array::from_fn(|i| py_sum((0..3).map(|j| cov[i][j] * v[j])));
        let mag = nv.iter().map(|x| x.abs()).fold(f64::NEG_INFINITY, f64::max);
        if mag < 1e-9 {
            v = [1.0; 3];
            break;
        }
        v = [nv[0] / mag, nv[1] / mag, nv[2] / mag];
    }
    let dots: Vec<f64> = cols
        .iter()
        .map(|c| py_sum((0..3).map(|k| (f64::from(c[k]) - mean[k]) * v[k])))
        .collect();
    // first index of the minimum and of the maximum
    let mut lo_i = 0usize;
    let mut hi_i = 0usize;
    for (i, &d) in dots.iter().enumerate() {
        if d < dots[lo_i] {
            lo_i = i;
        }
        if d > dots[hi_i] {
            hi_i = i;
        }
    }
    let lo = cols[lo_i];
    let hi = cols[hi_i];
    let mut c0 = i64::from(to565(u32::from(hi[0]), u32::from(hi[1]), u32::from(hi[2])));
    let mut c1 = i64::from(to565(u32::from(lo[0]), u32::from(lo[1]), u32::from(lo[2])));
    if c0 == c1 {
        return (c0, c1);
    }
    const WEIGHTS: [(f64, f64); 4] = [
        (1.0, 0.0),
        (0.0, 1.0),
        (2.0 / 3.0, 1.0 / 3.0),
        (1.0 / 3.0, 2.0 / 3.0),
    ];
    for _ in 0..2 {
        let p0 = rgb_of565(c0);
        let p1 = rgb_of565(c1);
        let pal = [p0, p1, mix(p0, p1, 2, 1), mix(p0, p1, 1, 2)];
        let mut a00 = 0.0f64;
        let mut a01 = 0.0f64;
        let mut a11 = 0.0f64;
        let mut b0 = [0f64; 3];
        let mut b1 = [0f64; 3];
        for c in cols {
            let target = [i64::from(c[0]), i64::from(c[1]), i64::from(c[2])];
            let mut k = 0usize;
            let mut best_d = i64::MAX;
            for (i, q) in pal.iter().enumerate() {
                let d: i64 = (0..3).map(|ch| (q[ch] - target[ch]).pow(2)).sum();
                if d < best_d {
                    best_d = d;
                    k = i;
                }
            }
            let (w0, w1) = WEIGHTS[k];
            a00 += w0 * w0;
            a01 += w0 * w1;
            a11 += w1 * w1;
            for ch in 0..3 {
                b0[ch] += w0 * f64::from(c[ch]);
                b1[ch] += w1 * f64::from(c[ch]);
            }
        }
        let det = a00 * a11 - a01 * a01;
        if det.abs() < 1e-6 {
            break;
        }
        let mut e0 = [0u32; 3];
        let mut e1 = [0u32; 3];
        for ch in 0..3 {
            // Python int() truncates toward zero, as `as` does
            let x0 = ((a11 * b0[ch] - a01 * b1[ch]) / det + 0.5) as i64;
            let x1 = ((a00 * b1[ch] - a01 * b0[ch]) / det + 0.5) as i64;
            e0[ch] = x0.clamp(0, 255) as u32;
            e1[ch] = x1.clamp(0, 255) as u32;
        }
        let n0 = i64::from(to565(e0[0], e0[1], e0[2]));
        let n1 = i64::from(to565(e1[0], e1[1], e1[2]));
        if (n0, n1) == (c0, c1) {
            break;
        }
        c0 = n0;
        c1 = n1;
    }
    (c0, c1)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic noise (the Python tests use `random.Random`, which has no Rust equivalent here).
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

    fn gradient(w: usize, h: usize) -> Vec<u8> {
        let mut out = Vec::new();
        for y in 0..h {
            for x in 0..w {
                let gr = if w > 1 { x * 255 / (w - 1) } else { 0 };
                let gg = if h > 1 { y * 255 / (h - 1) } else { 0 };
                out.extend_from_slice(&[gr as u8, gg as u8, 128, 255]);
            }
        }
        out
    }

    fn solid(w: usize, h: usize, px: Rgba) -> Vec<u8> {
        px.iter().copied().cycle().take(w * h * 4).collect()
    }

    #[test]
    fn direct_formats_are_fixed_points() {
        let (w, h) = (20, 12); // not block aligned on purpose
        for fmt in [0, 1, 2, 3, 4, 5, 6] {
            let img = noise(w, h, u64::from(fmt) + 1);
            let enc = encode(fmt, w, h, &img, None).unwrap();
            assert_eq!(enc.len(), encoded_size(fmt, w, h).unwrap());
            let dec = decode(fmt, w, h, &enc, None).unwrap();
            assert_eq!(encode(fmt, w, h, &dec, None).unwrap(), enc, "fmt {fmt}");
            assert_eq!(
                decode(fmt, w, h, &encode(fmt, w, h, &dec, None).unwrap(), None).unwrap(),
                dec
            );
        }
    }

    #[test]
    fn rgba8_is_lossless() {
        let img = noise(8, 8, 9);
        let enc = encode(GX_TF_RGBA8, 8, 8, &img, None).unwrap();
        assert_eq!(decode(GX_TF_RGBA8, 8, 8, &enc, None).unwrap(), img);
    }

    #[test]
    fn palette_formats_round_trip() {
        let (w, h) = (16, 16);
        for (fmt, tlut_fmt, count) in [(8, 2, 16), (9, 1, 256), (9, 0, 256), (10, 2, 64)] {
            let img = noise(w, h, 3);
            let pal = make_palette(&img, fmt, tlut_fmt, count).unwrap();
            let limit = match fmt {
                8 => 16,
                9 => 256,
                _ => count,
            };
            assert!(!pal.is_empty() && pal.len() <= count.min(limit));
            let tlut = encode_tlut(&pal, tlut_fmt, count).unwrap();
            assert_eq!(tlut.len(), count * 2);
            let enc = encode(fmt, w, h, &img, Some(&pal)).unwrap();
            let dec = decode(
                fmt,
                w,
                h,
                &enc,
                Some(&decode_tlut(&tlut, tlut_fmt, count).unwrap()),
            )
            .unwrap();
            assert_eq!(dec.len(), w * h * 4);

            // an image that already uses <= n palette colours comes back exactly
            let cols: [Rgba; 4] = [
                [255, 0, 0, 255],
                [0, 255, 0, 255],
                [0, 0, 255, 255],
                [0, 0, 0, 0],
            ];
            let few: Vec<u8> = (0..w * h).flat_map(|i| cols[i % 4]).collect();
            let pal = make_palette(&few, fmt, GX_TL_RGB5A3, count).unwrap();
            let tlut = encode_tlut(&pal, 2, count).unwrap();
            let enc = encode(fmt, w, h, &few, Some(&pal)).unwrap();
            let dec = decode(
                fmt,
                w,
                h,
                &enc,
                Some(&decode_tlut(&tlut, 2, count).unwrap()),
            )
            .unwrap();
            assert_eq!(dec, few);
        }
    }

    #[test]
    fn cmpr_quality_and_alpha() {
        let (w, h) = (32, 32);
        let mut img = gradient(w, h);
        let enc = encode(GX_TF_CMPR, w, h, &img, None).unwrap();
        assert_eq!(enc.len(), encoded_size(GX_TF_CMPR, w, h).unwrap());
        let dec = decode(GX_TF_CMPR, w, h, &enc, None).unwrap();
        let err: usize = img
            .iter()
            .zip(&dec)
            .map(|(a, b)| usize::from(a.abs_diff(*b)))
            .sum();
        assert!((err as f64) / (img.len() as f64) < 6.0);
        for i in (0..img.len()).step_by(8) {
            img[i + 3] = 0; // every other pixel transparent
        }
        let dec = decode(
            GX_TF_CMPR,
            w,
            h,
            &encode(GX_TF_CMPR, w, h, &img, None).unwrap(),
            None,
        )
        .unwrap();
        assert!((0..img.len()).step_by(8).all(|i| dec[i + 3] == 0));
        assert!((4..img.len()).step_by(8).all(|i| dec[i + 3] == 255));
        let flat = solid(w, h, [10, 20, 30, 255]);
        let dec = decode(
            GX_TF_CMPR,
            w,
            h,
            &encode(GX_TF_CMPR, w, h, &flat, None).unwrap(),
            None,
        )
        .unwrap();
        assert!(flat.iter().zip(&dec).all(|(a, b)| a.abs_diff(*b) <= 8));
    }

    #[test]
    fn composite_kind_reads_the_pixels() {
        let n = 32 * 32;
        assert_eq!(
            composite_kind(&solid(32, 32, [200, 180, 60, 255])).unwrap(),
            "opaque"
        );
        // a cutout: alpha is only ever off or on
        let mut cut = solid(32, 32, [200, 180, 60, 255]);
        for i in 0..n {
            cut[i * 4 + 3] = if i % 2 == 1 { 0 } else { 255 };
        }
        assert_eq!(composite_kind(&cut).unwrap(), "mask");
        // a gradient over a real picture: alpha in between, on more than a scattering
        let mut grad = Vec::new();
        for y in 0..32u8 {
            for x in 0..32u8 {
                grad.extend_from_slice(&[x * 8, y * 8, 128, 255]);
            }
        }
        grad[3] = 128;
        assert_eq!(composite_kind(&grad).unwrap(), "opaque"); // one stray pixel is dithering
        for i in (0..30 * 4).step_by(4) {
            grad[i + 3] = 128;
        }
        assert_eq!(composite_kind(&grad).unwrap(), "blend");
        // a cutout with soft edges is still a cutout
        let mut soft = grad.clone();
        for i in 0..n {
            soft[i * 4 + 3] = if i < 40 {
                0
            } else if i < 52 {
                128
            } else {
                255
            };
        }
        assert_eq!(composite_kind(&soft).unwrap(), "mask");
        // an overlay: nothing solid anywhere, so it has to be blended
        let mut over = grad.clone();
        for i in 0..n {
            over[i * 4 + 3] = (40 + (i % 32) * 5).min(200) as u8;
        }
        assert_eq!(composite_kind(&over).unwrap(), "alpha");
        // a flat colour whose picture is entirely in the alpha
        let mut flat = solid(32, 32, [10, 10, 10, 255]);
        for i in 0..n {
            flat[i * 4 + 3] = ((i * 255) / n) as u8;
        }
        assert_eq!(composite_kind(&flat).unwrap(), "alpha");
        // paint on a black ground
        let mut paint = solid(32, 32, [0, 0, 0, 255]);
        for i in (0..n).step_by(4) {
            paint[i * 4..i * 4 + 3].copy_from_slice(&[0xD0, 0xD0, 0xD0]);
        }
        assert_eq!(composite_kind(&paint).unwrap(), "add");
        // an evenly dark surface has no pure black in it
        assert_eq!(
            composite_kind(&solid(32, 32, [26, 24, 22, 255])).unwrap(),
            "opaque"
        );
    }

    #[test]
    fn names_and_sizes() {
        assert_eq!(format_name(14), Some("CMPR"));
        assert_eq!(format_name(7), None);
        assert_eq!(encoded_size(GX_TF_CMPR, 16, 8).unwrap(), 64);
        assert_eq!(encoded_size(GX_TF_RGBA8, 5, 5).unwrap(), 4 * 64);
    }

    #[test]
    fn bad_input_is_an_error_not_a_panic() {
        assert!(encoded_size(7, 4, 4).is_err());
        assert!(decode(7, 4, 4, &[], None).is_err());
        assert!(encode(7, 4, 4, &[], None).is_err());
        assert!(decode_tlut(&[0, 1], GX_TL_RGB565, 2).is_err());
        assert!(decode_tlut(&[0; 4], 9, 2).is_err());
        assert!(encode(GX_TF_C4, 2, 2, &[0; 16], None).is_err()); // no palette to index into
        assert!(encode(GX_TF_C4, 2, 2, &[0; 16], Some(&[])).is_err());
        assert!(make_palette(&[0; 16], GX_TF_I8, 0, 4).is_err());
        assert!(composite_kind(&[1, 2, 3, 4, 5]).is_err());
        assert!(quantise(&[1, 2, 3], 4).is_err());
        // short data is zero padded, as in Python
        let short = decode(GX_TF_I8, 2, 2, &[255], None).unwrap();
        assert_eq!(
            short,
            [255, 255, 255, 255, 0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255]
        );
    }

    #[test]
    fn to_png_writes_a_png_signature() {
        let png = to_png(2, 1, &[1, 2, 3, 4, 5, 6, 7, 8]).unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    }
}
