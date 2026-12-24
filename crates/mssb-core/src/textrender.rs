//! Port of zzzzdat/textrender.py.
//!
//! Draw text strings the way the game draws them.
//!
//! What the text engine needs, and where the editor finds it:
//!
//! * **Font pages** -- the four textures of the pack right before bank 0 in the
//!   DOL's screen table (entry 78 in the US index, once labelled "Title screen
//!   text"): style 0 and 3 are the large font, 1024 x 132 = six rows of 22-px
//!   cells; styles 1 and 2 the small one, six rows of 18-px cells. Row 0 of
//!   each page is the fixed-grid ASCII font at 11 px (9 small) per code; the
//!   proportional font's cells are 22 px (18) wide, 46 to a row.
//! * **Controller icons** -- the nine-texture pack right after bank 0.
//! * **Metrics** -- `altFontWidths` in main.dol (src/text/text_draw.c's
//!   FontMetricsTables): per-glyph widths and y offsets for both fonts in four
//!   styles, then the ten colours the colour words select. Found in any build
//!   by the colour table's bytes.
//! * **Remap and digits** -- bank 0's string 7 maps a grid-font word to a cell
//!   of the proportional font; string 1 gives the digit cells; string 5 the
//!   first cell the width table covers.
//!
//! The Japanese release keeps the same things in other places ([`Font::japanese`]): only the
//! small fonts have metrics, for 90 cells, and there is no remap.
//!
//! `render` walks a string exactly as DrawText does (spacing, colours, font
//! switches, icons, inserted values drawn as 0) and composes the glyph sprites
//! into an RGBA image, tinted by the colour in force, on a transparent ground.
//!
//! Where Python would raise IndexError on a short table, this port returns an
//! error. Pixel arithmetic is integer, as in Python.

use anyhow::{anyhow, bail, Result};

use crate::text::Script;
use crate::{gx, text};

pub const ALT_COUNT: usize = 0x65; // grid-font metric rows
pub const PROP_COUNT: usize = 0xCB; // proportional-font metric rows
/// The European release's rows: it leaves out 36 glyphs that nothing uses.
pub const PROP_COUNT_EU: usize = 0xA7;

/// Where the colours are inside the metrics object, after two tables for each font.
const fn colours_off(rows: usize) -> usize {
    (ALT_COUNT + rows) * 4 * 2
}
/// colours 1..4, the same in every build
pub const COLOUR_SIG: [u8; 16] = [
    0xff, 0x15, 0xb1, 0x00, 0xb8, 0x90, 0x00, 0x00, 0xff, 0x00, 0x00, 0x00, 0x00, 0x99, 0x00, 0x00,
];
pub const ICON_W: i64 = 28;
pub const ICON_H: i64 = 20;
pub const LARGE: i64 = 22;
pub const SMALL: i64 = 18;
/// Default padding around a rendered string, in pixels.
pub const PAD: i64 = 2;

/// An RGBA8 image, row-major, 4 bytes a pixel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub w: usize,
    pub h: usize,
    pub rgba: Vec<u8>,
}

impl Image {
    /// The image as an 8-bit RGBA PNG (`gx.to_png`).
    pub fn png(&self) -> Result<Vec<u8>> {
        gx::to_png(self.w, self.h, &self.rgba)
    }
}

/// The font's metric tables. Widths are unsigned bytes; y offsets are signed
/// bytes. Each row holds one value per style 0..3.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Metrics {
    pub alt_widths: Vec<[u8; 4]>, // [code][style]
    pub widths: Vec<[u8; 4]>,     // [cell - base - 1][style]
    pub alt_yoffs: Vec<[i8; 4]>,
    pub yoffs: Vec<[i8; 4]>,
    pub colours: [u32; 10], // RGBA words, [0] unused
}

impl Metrics {
    /// Parse a metrics blob that starts at the metrics object, with this many rows for the
    /// proportional font. Errors when the
    /// blob is shorter than the colour table's end (Python's struct.unpack_from).
    pub fn parse(blob: &[u8], rows: usize) -> Result<Metrics> {
        let colours_off = colours_off(rows);
        let (widths, half) = (ALT_COUNT * 4, colours_off / 2);
        if blob.len() < colours_off + 40 {
            bail!(
                "metrics blob is {} bytes, needs {}",
                blob.len(),
                colours_off + 40
            );
        }
        let row = |off: usize, i: usize| -> [u8; 4] {
            let p = off + i * 4;
            [blob[p], blob[p + 1], blob[p + 2], blob[p + 3]]
        };
        let aw: Vec<[u8; 4]> = (0..ALT_COUNT).map(|i| row(0, i)).collect();
        let w: Vec<[u8; 4]> = (0..rows).map(|i| row(widths, i)).collect();
        let ay: Vec<[i8; 4]> = (0..ALT_COUNT)
            .map(|i| row(half, i).map(|v| v as i8))
            .collect();
        let y: Vec<[i8; 4]> = (0..rows)
            .map(|i| row(half + widths, i).map(|v| v as i8))
            .collect();
        let mut colours = [0u32; 10];
        for (k, c) in colours.iter_mut().enumerate() {
            let p = colours_off + k * 4;
            *c = u32::from_be_bytes([blob[p], blob[p + 1], blob[p + 2], blob[p + 3]]);
        }
        Ok(Metrics {
            alt_widths: aw,
            widths: w,
            alt_yoffs: ay,
            yoffs: y,
            colours,
        })
    }

    /// Find the metrics in a DOL by the colour table's bytes. `None` when the
    /// signature is absent or too close to the start for the object to fit.
    pub fn find(dol: &[u8], rows: usize) -> Result<Option<Metrics>> {
        let colours_off = colours_off(rows);
        let Some(i) = dol.windows(COLOUR_SIG.len()).position(|w| w == COLOUR_SIG) else {
            return Ok(None);
        };
        if i < 4 + colours_off {
            return Ok(None); // colour 0 precedes the signature
        }
        let start = i - 4 - colours_off;
        let end = (start + colours_off + 40).min(dol.len());
        Metrics::parse(&dol[start..end], rows).map(Some)
    }

    /// The Japanese release's metrics: `[90][2]` widths for the two small fonts, right
    /// before the colour table. Everything else is as wide as its cell.
    pub fn find_japanese(dol: &[u8]) -> Option<Metrics> {
        const NARROW: usize = 90;
        let sig = dol.windows(COLOUR_SIG.len());
        let table = sig.enumerate().find(|(_, w)| *w == COLOUR_SIG)?.0;
        let table = table.checked_sub(4)?; // colour 0 precedes the signature
        let narrow = dol.get(table.checked_sub(NARROW * 2)?..table)?;
        let colours = dol.get(table..table + 40)?;
        let mut widths = vec![[LARGE as u8, SMALL as u8, SMALL as u8, LARGE as u8]; PROP_COUNT];
        for (w, n) in widths.iter_mut().zip(narrow.as_chunks::<2>().0) {
            [w[1], w[2]] = *n;
        }
        let mut out = [0u32; 10];
        for (c, b) in out.iter_mut().zip(colours.as_chunks::<4>().0) {
            *c = u32::from_be_bytes(*b);
        }
        Some(Metrics {
            alt_widths: vec![[11, 9, 9, 11]; ALT_COUNT],
            widths,
            alt_yoffs: vec![[0; 4]; ALT_COUNT],
            yoffs: vec![[0; 4]; PROP_COUNT],
            colours: out,
        })
    }

    /// Each colour as a CSS hex string (RGB; the alpha byte is dropped).
    pub fn colour_css(&self) -> Vec<String> {
        self.colours
            .iter()
            .map(|c| format!("#{:06x}", c >> 8))
            .collect()
    }
}

/// Everything the renderer draws with.
///
/// `pages` is indexed by style (0..3), `icons` by icon number (0..8),
/// `remap` maps a grid-font word to a cell, `digits` holds the cells of
/// '0'..'9' and the minus sign (only the first is used), and `base` is the
/// first cell the proportional metrics cover.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Font {
    pub script: Script,
    pub pages: Vec<Image>,
    pub icons: Vec<Image>,
    pub metrics: Metrics,
    pub remap: Vec<u16>,
    pub digits: Vec<u16>,
    pub base: u16,
}

/// One drawing step, as `layout` reports it. Glyph coordinates are relative
/// to the image, before padding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    /// A glyph: `page` is the style of the font page it is cut from, (`sx`,
    /// `sy`) its top-left on that page, (`w` x `h`) its size, `tint` the
    /// colour it is multiplied by.
    Glyph {
        x: i64,
        y: i64,
        page: usize,
        sx: i64,
        sy: i64,
        w: i64,
        h: i64,
        tint: [u8; 3],
    },
    /// A controller icon (number 0..8), drawn untinted.
    Icon { x: i64, y: i64, icon: usize },
}

/// Font metrics for one style: (cell width, space width).
pub fn style_size(style: usize) -> (i64, i64) {
    if style == 1 || style == 2 {
        (SMALL, 9)
    } else {
        (LARGE, 11)
    }
}

/// Python `row[style]`: an error when the style is past the table.
fn at<T: Copy>(row: &[T], style: usize) -> Result<T> {
    row.get(style)
        .copied()
        .ok_or_else(|| anyhow!("font metrics have no style {style}"))
}

fn tint_of(colour: u32) -> [u8; 3] {
    [
        ((colour >> 24) & 255) as u8,
        ((colour >> 16) & 255) as u8,
        ((colour >> 8) & 255) as u8,
    ]
}

impl Font {
    /// Build the font from the pieces `Store.font` reads: the four font pages,
    /// the nine icons, the metrics and bank 0's strings (remap in string 7,
    /// digits in string 1, base in the first cell of string 5).
    pub fn from_bank0(
        pages: Vec<Image>,
        icons: Vec<Image>,
        metrics: Metrics,
        bank0: &[Vec<u16>],
    ) -> Result<Font> {
        let remap = text::remap_table(bank0)?.to_vec();
        let digits = bank0
            .get(1)
            .ok_or_else(|| anyhow!("bank 0 has no string 1"))?
            .clone();
        let first = bank0
            .get(5)
            .and_then(|s| s.first())
            .ok_or_else(|| anyhow!("bank 0 string 5 is empty"))?;
        Ok(Font {
            script: Script::Latin,
            pages,
            icons,
            metrics,
            remap,
            digits,
            base: first & 0x7FFF,
        })
    }

    /// The Japanese release's font. Its digits are in string 1 and the cell before the
    /// narrow ones in string 4.
    pub fn japanese(
        pages: Vec<Image>,
        icons: Vec<Image>,
        metrics: Metrics,
        bank0: &[Vec<u16>],
    ) -> Result<Font> {
        let [_, digits, _, _, first, ..] = bank0 else {
            bail!("bank 0 is cut short");
        };
        let first = first
            .first()
            .ok_or_else(|| anyhow!("bank 0 string 4 is empty"))?;
        Ok(Font {
            script: Script::Japanese,
            pages,
            icons,
            metrics,
            remap: Vec::new(),
            digits: digits.clone(),
            base: first & 0x7FFF,
        })
    }

    /// (cell width, space width) for a style, as DrawText sets them.
    pub fn style_size(&self, style: usize) -> (i64, i64) {
        style_size(style)
    }

    /// (page x, page y, width, y offset) of a proportional-font cell.
    pub fn prop_glyph(&self, cell: i64, style: usize) -> Result<(i64, i64, i64, i64)> {
        let (w, _) = style_size(style);
        let cell = cell.rem_euclid(0x844);
        let row2 = cell - i64::from(self.base) - 1;
        let (gw, yo) = if (0..self.metrics.widths.len() as i64).contains(&row2) {
            let r = row2 as usize;
            let width = at(
                self.metrics
                    .widths
                    .get(r)
                    .ok_or_else(|| anyhow!("font metrics are short"))?,
                style,
            )?;
            let yoff = at(
                self.metrics
                    .yoffs
                    .get(r)
                    .ok_or_else(|| anyhow!("font metrics are short"))?,
                style,
            )?;
            (i64::from(width), i64::from(yoff))
        } else {
            (w, 0)
        };
        Ok(((cell % 46) * w, (cell / 46) * w, gw, yo))
    }

    /// (page x, page y, width, y offset) of a grid-font code.
    pub fn grid_glyph(&self, code: i64, style: usize) -> Result<(i64, i64, i64, i64)> {
        let (w, sp) = style_size(style);
        let (gw, yo) = if (0..ALT_COUNT as i64).contains(&code) {
            let r = code as usize;
            let width = at(
                self.metrics
                    .alt_widths
                    .get(r)
                    .ok_or_else(|| anyhow!("font metrics are short"))?,
                style,
            )?;
            let yoff = at(
                self.metrics
                    .alt_yoffs
                    .get(r)
                    .ok_or_else(|| anyhow!("font metrics are short"))?,
                style,
            )?;
            (i64::from(width), i64::from(yoff))
        } else {
            (sp, 0)
        };
        Ok(((code % 0x5C) * sp, (code / 0x5C) * w, gw, yo))
    }
}

/// Copy a w x h sprite from `src` at (sx, sy) to `dst` at (dx, dy), multiplying
/// its colour by the tint and alpha-compositing over what is there. Pixels
/// outside either image are skipped.
#[allow(clippy::too_many_arguments)]
fn blit(
    dst: &mut Image,
    src: &Image,
    sx: i64,
    sy: i64,
    w: i64,
    h: i64,
    dx: i64,
    dy: i64,
    tint: [u8; 3],
) -> Result<()> {
    let [tr, tg, tb] = tint.map(i64::from);
    let (sw, sh) = (src.w as i64, src.h as i64);
    let (dw, dh) = (dst.w as i64, dst.h as i64);
    let short = || anyhow!("texture pixels are short for their size");
    for yy in 0..h {
        let y0 = sy + yy;
        let y1 = dy + yy;
        if !(0 <= y0 && y0 < sh && 0 <= y1 && y1 < dh) {
            continue;
        }
        for xx in 0..w {
            let x0 = sx + xx;
            let x1 = dx + xx;
            if !(0 <= x0 && x0 < sw && 0 <= x1 && x1 < dw) {
                continue;
            }
            let si = ((y0 * sw + x0) * 4) as usize;
            let px = src.rgba.get(si..si + 4).ok_or_else(short)?;
            let a = i64::from(px[3]);
            if a == 0 {
                continue;
            }
            let r = i64::from(px[0]) * tr / 255;
            let g = i64::from(px[1]) * tg / 255;
            let b = i64::from(px[2]) * tb / 255;
            let di = ((y1 * dw + x1) * 4) as usize;
            let da = i64::from(dst.rgba[di + 3]);
            if da == 0 || a == 255 {
                dst.rgba[di..di + 4].copy_from_slice(&[r as u8, g as u8, b as u8, a as u8]);
            } else {
                let k = da * (255 - a) / 255;
                let oa = a + k;
                let d = &mut dst.rgba[di..di + 4];
                d[0] = ((r * a + i64::from(d[0]) * k) / oa) as u8;
                d[1] = ((g * a + i64::from(d[1]) * k) / oa) as u8;
                d[2] = ((b * a + i64::from(d[2]) * k) / oa) as u8;
                d[3] = oa as u8;
            }
        }
    }
    Ok(())
}

/// Walk a string as DrawText does. Returns the draw list, the width of the
/// widest line and the height of the block (lines times the font's line
/// height, which the caller's `style` picks).
pub fn layout(
    font: &Font,
    codes: &[u16],
    style: usize,
    colour: u32,
) -> Result<(Vec<Op>, i64, i64)> {
    let (mut w, mut sp) = style_size(style);
    let mut h = w;
    let mut cur_style = style;
    let mut grid = false;
    let (mut x, mut y) = (0i64, 0i64);
    let mut ops: Vec<Op> = Vec::new();
    let mut tint = tint_of(colour);
    let mut maxx = 0i64;
    let mut lines = 1i64;
    for &c in codes {
        if c & 0x4000 != 0 {
            let code = c & 0x3FFF;
            if code == 0 {
                break;
            }
            match code {
                1 => {
                    y += h;
                    x = 0;
                    lines += 1;
                }
                2 => x += sp,
                3 => x += w,
                0x5..=0xE => {
                    let n = usize::from(code - 5);
                    let cw = if n == 0 {
                        colour
                    } else {
                        font.metrics.colours[n] | (colour & 0xFF)
                    };
                    tint = tint_of(cw);
                }
                0xF..=0x12 => {
                    // an inserted value; the block would supply it, draw a 0
                    let digit = *font
                        .digits
                        .first()
                        .ok_or_else(|| anyhow!("bank 0 has no digit cells"))?;
                    let (sx, sy, _gw, yo) = font.prop_glyph(i64::from(digit), cur_style)?;
                    ops.push(Op::Glyph {
                        x,
                        y: y + yo,
                        page: cur_style,
                        sx,
                        sy,
                        w,
                        h,
                        tint,
                    });
                    x += w;
                }
                0x2D..=0x35 => {
                    ops.push(Op::Icon {
                        x,
                        y: y - 1,
                        icon: usize::from(code - 0x2D),
                    });
                    x += ICON_W;
                }
                0x37 => {
                    cur_style = 3;
                    w = LARGE;
                    h = LARGE;
                    sp = 11;
                }
                0x38 => {
                    cur_style = style;
                    (w, sp) = style_size(style);
                    h = w;
                }
                0x39 => grid = true,
                0x3A => grid = false,
                _ => {}
            }
        } else {
            let half = match font.script {
                Script::Latin => grid,
                Script::Japanese => c & 0x8000 == 0,
            };
            let (sx, sy, gw, yo) = if half {
                font.grid_glyph(i64::from(c & 0x7FFF), cur_style)?
            } else {
                let cell = if c & 0x8000 != 0 {
                    c & 0x7FFF
                } else {
                    font.remap.get(usize::from(c)).map_or(0, |&r| r & 0x7FFF)
                };
                font.prop_glyph(i64::from(cell), cur_style)?
            };
            ops.push(Op::Glyph {
                x,
                y: y + yo,
                page: cur_style,
                sx,
                sy,
                w: gw,
                h,
                tint,
            });
            x += gw;
        }
        maxx = maxx.max(x);
    }
    let line_h = if style == 0 || style == 3 {
        LARGE
    } else {
        SMALL
    };
    Ok((ops, maxx, lines * line_h))
}

/// Draw a string into a new image: the layout, padded by `pad` on each side
/// (plus one more row at the bottom), on a transparent ground.
pub fn render(font: &Font, codes: &[u16], style: usize, colour: u32, pad: i64) -> Result<Image> {
    let (ops, w, h) = layout(font, codes, style, colour)?;
    let iw = usize::try_from((w + pad * 2).max(1))?;
    let ih = usize::try_from((h + pad * 2 + 2).max(1))?;
    let len = iw
        .checked_mul(ih)
        .and_then(|v| v.checked_mul(4))
        .ok_or_else(|| anyhow!("text image is too large"))?;
    let mut img = Image {
        w: iw,
        h: ih,
        rgba: vec![0; len],
    };
    for op in ops {
        match op {
            Op::Glyph {
                x,
                y,
                page,
                sx,
                sy,
                w,
                h,
                tint,
            } => {
                let src = font
                    .pages
                    .get(page)
                    .ok_or_else(|| anyhow!("font has no page for style {page}"))?;
                blit(&mut img, src, sx, sy, w, h, x + pad, y + pad, tint)?;
            }
            Op::Icon { x, y, icon } => {
                let ic = font
                    .icons
                    .get(icon)
                    .ok_or_else(|| anyhow!("font has no icon {icon}"))?;
                let (iw, ih) = (ic.w as i64, ic.h as i64);
                blit(
                    &mut img,
                    ic,
                    0,
                    0,
                    iw,
                    ih,
                    x + pad,
                    y + pad + 1,
                    [255, 255, 255],
                )?;
            }
        }
    }
    Ok(img)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enc(s: &str) -> Vec<u16> {
        let mut out = Vec::new();
        for ch in s.chars() {
            let c = if ch == ' ' {
                0x4002
            } else if ch == '\n' {
                0x4001
            } else if ch.is_ascii_lowercase() {
                (ch as u16) - 0x61 + 0x3E
            } else {
                (ch as u16) - 0x21
            };
            out.push(c);
        }
        out.push(0x4000);
        out
    }

    fn solid(w: usize, h: usize, rgba: [u8; 4]) -> Image {
        Image {
            w,
            h,
            rgba: rgba.repeat(w * h),
        }
    }

    /// A DOL-shaped metrics blob: grid widths 11, proportional widths 20, y
    /// offsets 0/-1, the colour table. Returns the DOL with the blob inside.
    fn test_dol() -> Vec<u8> {
        let mut blob = vec![0u8; colours_off(PROP_COUNT) + 40];
        for i in 0..ALT_COUNT {
            blob[i * 4..i * 4 + 4].copy_from_slice(&[11, 9, 9, 11]);
        }
        for i in 0..PROP_COUNT {
            blob[0x194 + i * 4..0x194 + i * 4 + 4].copy_from_slice(&[20, 16, 16, 20]);
            blob[0x654 + i * 4] = 0xFF; // -1 in style 0
        }
        let cols: [u32; 10] = [
            0, 0xFF15B100, 0xB8900000, 0xFF000000, 0x00990000, 0x0000FF00, 0x80000000, 0x33996600,
            0x33339900, 0,
        ];
        for (k, c) in cols.iter().enumerate() {
            blob[colours_off(PROP_COUNT) + k * 4..colours_off(PROP_COUNT) + k * 4 + 4]
                .copy_from_slice(&c.to_be_bytes());
        }
        let mut dol = vec![0u8; 100];
        dol.extend_from_slice(&blob);
        dol.extend_from_slice(&[0u8; 100]);
        dol
    }

    fn test_font() -> Font {
        let dol = test_dol();
        let metrics = Metrics::find(&dol, PROP_COUNT).unwrap().unwrap();
        let white = [255, 255, 255, 255];
        Font {
            script: Script::Latin,
            pages: vec![
                solid(1024, 132, white),
                solid(1024, 108, white),
                solid(1024, 132, white),
                solid(1024, 108, white),
            ],
            icons: vec![solid(28, 20, [0, 0, 255, 255]); 9],
            metrics,
            remap: (0..0x60).map(|i| 0x8040 + i).collect(),
            digits: (0..11).map(|i| 0x8010 + i).collect(),
            base: 0x33,
        }
    }

    #[test]
    fn metrics_found_in_dol() {
        let dol = test_dol();
        let m = Metrics::find(&dol, PROP_COUNT).unwrap().unwrap();
        assert_eq!(m.colours[3], 0xFF000000);
        assert_eq!(m.widths[0][0], 20);
        assert_eq!(m.yoffs[0][0], -1);
        assert_eq!(m.colour_css()[3], "#ff0000");
        // the European one has fewer rows: the second font's are moved up
        let mut eu = dol.clone();
        let half = colours_off(PROP_COUNT) / 2;
        let at = 100;
        let cut = (PROP_COUNT - PROP_COUNT_EU) * 4;
        eu.drain(at + 2 * half - cut..at + 2 * half);
        eu.drain(at + half - cut..at + half);
        let e = Metrics::find(&eu, PROP_COUNT_EU).unwrap().unwrap();
        assert_eq!(
            (e.widths.len(), &e.alt_yoffs),
            (PROP_COUNT_EU, &m.alt_yoffs)
        );
        assert_eq!((e.yoffs[0][0], e.colours), (-1, m.colours));
        assert_eq!(Metrics::find(&[0u8; 64], PROP_COUNT).unwrap(), None);
        // a signature too close to the start: no room for colour 0
        let mut short = vec![0u8; 0x100];
        short[4..20].copy_from_slice(&COLOUR_SIG);
        assert_eq!(Metrics::find(&short, PROP_COUNT).unwrap(), None);
        // a truncated blob is an error, as Python's struct.unpack_from is
        assert!(Metrics::parse(&dol[..colours_off(PROP_COUNT)], PROP_COUNT).is_err());
    }

    #[test]
    fn japanese_widths_come_from_the_cell_or_the_table() {
        let mut dol = vec![0u8; 64];
        dol.extend([18, 18].repeat(29));
        dol.extend([10, 9]); // the 30th narrow cell
        dol.extend([18, 18].repeat(60));
        dol.extend([0; 4]);
        dol.extend(COLOUR_SIG);
        dol.extend([0; 60]);
        let bank = [
            vec![],
            (0..11).map(|i| 0x804C + i).collect(),
            vec![],
            vec![],
            vec![0x802F],
        ];
        let f = test_font();
        let m = Metrics::find_japanese(&dol).unwrap();
        assert_eq!(m.colours[3], 0xFF000000);
        let font = Font::japanese(f.pages, f.icons, m, &bank).unwrap();
        let width = |c: &[u16], style| layout(&font, c, style, !0).unwrap().1;
        assert_eq!(width(&[0x804D], 0), 22);
        assert_eq!(width(&[0x804D], 1), 10);
        assert_eq!(width(&[0x804D], 2), 9);
        assert_eq!(width(&[0x8195], 1), 18);
        assert_eq!(width(&[0x20], 0), 11);
        assert!(Metrics::find_japanese(&dol[200..]).is_none());
    }

    #[test]
    fn render_layout_and_colour() {
        let font = test_font();
        let codes = [
            vec![0x4039],
            enc("Hi")[..2].to_vec(),
            vec![0x4002, 0x4008, 0x3E, 0x4001, 0x402E, 0x4003],
        ]
        .concat();
        let (ops, w, h) = layout(&font, &codes, 0, 0xFFFF_FFFF).unwrap();
        assert_eq!(h, 44); // two lines of 22 px
        assert_eq!(w, 28 + 22); // line two: the icon and a wide space; line one is 4 x 11
        match ops[2] {
            Op::Glyph { tint, .. } => assert_eq!(tint, [255, 0, 0]), // 'a' drawn red
            _ => panic!("expected a glyph"),
        }
        assert_eq!(
            ops[3],
            Op::Icon {
                x: 0,
                y: 21,
                icon: 1
            }
        ); // the A button on line two
        let img = render(&font, &codes, 0, 0xFFFF_FFFF, PAD).unwrap();
        assert_eq!((img.w, img.h), (50 + 4, 44 + 6));
        // the red 'a' landed at x = 33 + 2 (pad), y = 2 on the first line
        let i = (2 * img.w + 35) * 4;
        assert_eq!(&img.rgba[i..i + 4], b"\xff\x00\x00\xff");
        assert_eq!(&img.png().unwrap()[..8], b"\x89PNG\r\n\x1a\n");
    }

    #[test]
    fn render_proportional_and_style() {
        let font = test_font();
        let (ops, w, h) = layout(&font, &[0x3E, 0x8035], 1, 0xFFFF_FFFF).unwrap();
        assert_eq!((h, w), (18, 32)); // small-style proportional widths
        let widths: Vec<i64> = ops
            .iter()
            .map(|o| match o {
                Op::Glyph { w, .. } => *w,
                _ => -1,
            })
            .collect();
        assert_eq!(widths, vec![16, 16]);
        match ops[1] {
            // a direct cell number: 0x35 is cell 7 of row 1, in 18-px cells
            Op::Glyph { sx, sy, .. } => assert_eq!((sx, sy), (7 * 18, 18)),
            _ => panic!("expected a glyph"),
        }
    }

    #[test]
    fn empty_string_renders_blank() {
        let font = test_font();
        let img = render(&font, &[0x4000], 0, 0xFFFF_FFFF, PAD).unwrap();
        assert_eq!((img.w, img.h), (4, 22 + 4 + 2)); // one empty line of 22 px
        assert!(img.rgba.iter().all(|&b| b == 0));
    }

    #[test]
    fn blit_composites_partial_alpha() {
        let mut dst = Image {
            w: 1,
            h: 1,
            rgba: vec![0, 0, 255, 255],
        };
        let src = Image {
            w: 1,
            h: 1,
            rgba: vec![255, 0, 0, 128],
        };
        blit(&mut dst, &src, 0, 0, 1, 1, 0, 0, [255, 255, 255]).unwrap();
        // k = 255 * 127 / 255 = 127, oa = 255: red (255 * 128 + 0) / 255, blue (0 + 255 * 127) / 255
        assert_eq!(dst.rgba, vec![128, 0, 127, 255]);
    }

    #[test]
    fn missing_style_is_an_error_only_when_drawn() {
        let font = test_font();
        assert!(layout(&font, &[0x3E], 7, 0xFFFF_FFFF).is_err());
        // no glyphs, so nothing reads a metric
        assert!(layout(&font, &[0x4000], 7, 0xFFFF_FFFF).is_ok());
    }
}
