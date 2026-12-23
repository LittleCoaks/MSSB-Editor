//! Port of zzzzdat/c3.py (parsing and geometry). The OBJ and glTF writers are in gltf.rs.
//!
//! Nintendo CharPipeline (C3) GeoPalette models and actor skeletons.
//!
//! Layout (all offsets relative to the GeoPalette section start unless noted),
//! after roeming/MSSB-Export-Models `helper_c3.py`:
//!
//! ```text
//!     GeoPaletteHeader   u32 version (0x005BBC61), u32 userDataSize, u32 pUserData,
//!                        u32 numDescriptors, u32 pDescriptorArray
//!     GeoDescriptor      u32 pDisplayObject, u32 pName
//!     DisplayObjectLayout (offsets relative to the layout itself)
//!                        u32 pPosition, u32 pColor, u32 pTexture, u32 pLighting,
//!                        u32 pDisplay, u8 numTextures, pad[3]
//!     Position/Normal    u32 pArray, u16 count, u8 quantize, u8 numComponents (+f32 ambient for lighting)
//!     Texture            u32 pCoords, u16 count, u8 quantize, u8 numComponents, u32 pTplName, u32 pPalette
//!     Display            u32 pPrimitiveBank, u32 pStateList, u16 numStates
//!     DisplayState       u8 id, pad[3], u32 setting, u32 pPrimitiveList, u32 byteLength
//! ```
//!
//! quantize: high nibble = GX component type (0 = u8, 1 = s8, 2 = u16, 3 = s16,
//! 4 = f32), low nibble = fixed-point fraction bits (ignored for f32). Display state ids: 1 = texture
//! (bits 0-12 texture index, 13-15 the channel it is bound to, 16-19 and 20-23 the wrap modes
//! across and down; a binding stays until the channel gets another),
//! 2 = vertex descriptor (13 components x 2 bits, GX order: pos-matrix, pos,
//! normal, color0, color1, tex0..tex7; 0 = absent, 2 = u8 index, 3 = u16 index),
//! 3 = texture stages, one mode per 4 bits from the lowest, 4 = matrix load. Primitive lists are GX display lists: 0x61 = BP register
//! (skip 4), 0x00 = nop, 0x80 quads, 0x90 triangles, 0x98 strip, 0xA0 fan
//! (each followed by u16 vertex count and packed index vertices).
//!
//! Actor (ACT) sections share the 0x007B7960 version word with ANIM banks.
//! Layout (Nintendo CharPipeline ACTLayout, offsets relative to the section):
//!
//! ```text
//!     0x00 version  0x04 u16 actorID, u16 totalBones  0x08 DSTree{offset 0xc, root 0x20}
//!     0x10 geoPalette id  0x14 u16 skinFileID ...  bones from 0x20, 0x1c each:
//!     u32 pControl, DSBranch{prev,next,parent,children}, u16 geoFileID (0xffff = none),
//!     u16 boneID, u8 inheritanceFlag, u8 drawingPriority
//!     CTRLControl (0x34): u8 type flags (1 scale, 2 euler, 4 quat, 8 translation),
//!       pad[3], Vec scale, Quaternion (x,y,z,w), Vec translation, pad.
//! ```

use std::collections::{HashMap, HashSet};

use anyhow::{anyhow, Result};

use crate::anim::py_sum;

pub const GEOPALETTE_VERSION: u32 = 0x005B_BC61;
pub const ACT_VERSION: u32 = 0x007B_7960;

/// One vertex of a triangle: (position, normal, uv, colour) indices, None where absent.
pub type Key = (Option<usize>, Option<usize>, Option<usize>, Option<usize>);

/// 4x4 matrix, rows first, as c3.py's lists of lists.
pub type Mat4 = [[f64; 4]; 4];

pub(crate) const IDENTITY: Mat4 = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
    [0.0, 0.0, 0.0, 1.0],
];

/// One drawn set of triangles from a GeoPalette display list.
#[derive(Debug, Clone, PartialEq)]
pub struct Draw {
    pub texture: Option<usize>,
    /// index triples; None where absent
    pub tris: Vec<[Key; 3]>,
    /// the texture stages (display state 3)
    pub tev: u32,
    /// the base texture's wrap modes, S in the low nibble, T in the high: 1 repeat, 0 clamp, 2 mirror
    pub wrap: u32,
    /// the picture seen through `texture`, when that is only a mask
    pub picture: Option<Picture>,
    /// what the game lays over the texture (or over the masked picture)
    pub overlay: Option<Overlay>,
    /// A short code of the textures and settings it has on the console, the same in every model
    /// (`look_code`). 0 for a draw that has none.
    pub look: u32,
}

/// The second texture of a draw whose first is a mask.
#[derive(Debug, Clone, PartialEq)]
pub struct Picture {
    pub texture: usize,
    pub wrap: u32,
    /// The mask, once the draw's `texture` is the two of them in one. None while `texture` is
    /// the mask itself.
    pub mask: Option<usize>,
    /// each corner's index into the mesh's `uvs1`, in the order of the draw's `tris`
    pub uvs: Vec<[Option<usize>; 3]>,
}

/// A texture that a draw lays over its first one, on coordinates of its own.
#[derive(Debug, Clone, PartialEq)]
pub struct Overlay {
    pub blend: TexBlend,
    pub picture: Layer,
    /// thins the picture out, on another set of coordinates
    pub mask: Option<Layer>,
}

/// How an overlay joins what is below it. Its alpha says how much of it to use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TexBlend {
    Mix,
    Add,
    Subtract,
}

impl TexBlend {
    pub fn name(self) -> &'static str {
        match self {
            TexBlend::Mix => "mix",
            TexBlend::Add => "add",
            TexBlend::Subtract => "subtract",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Layer {
    pub texture: usize,
    pub wrap: u32,
    /// Its brightness is its alpha, as the console has it for the intensity formats. Known once
    /// the textures are (`export_model`).
    pub grey: bool,
    /// the set of coordinates it uses: 1 for the mesh's `uvs1`, 2 for `uvs2`
    pub set: usize,
    /// each corner's index into that set, in the order of the draw's `tris`
    pub uvs: Vec<[Option<usize>; 3]>,
}

/// The channels of the mask and the picture of a draw's overlay, by its texture stages: mode 7 of
/// the game's `Custom_SetState` lays a texture over the ones before it, and mode 6 is its mask.
fn overlay_channels(tev: u32) -> Option<(Option<usize>, usize)> {
    match (tev & 0xF, tev >> 4 & 0xF, tev >> 8 & 0xF) {
        (1..=4, 7, _) => Some((None, 1)),
        (1..=4, 6, 7) => Some((Some(1), 2)),
        (0xA, 0xC, 7) => Some((None, 2)),
        _ => None,
    }
}

/// The first two texture stages of a draw that takes its alpha from the first texture and its
/// colour from the second (modes 10 and 12 of the game's `Custom_SetState`).
const TEV_MASKED: u32 = 0xCA;

impl Draw {
    /// The triangles as model files want them. The console draws a triangle whose corners run
    /// clockwise, and glTF, COLLADA and OBJ take that as the back of the surface.
    pub fn outward(&self) -> impl Iterator<Item = [Key; 3]> + '_ {
        self.tris.iter().map(|&[a, b, c]| [a, c, b])
    }

    /// A draw with the defaults c3.py gives: one stage, repeat wrap.
    pub fn new(texture: Option<usize>, tris: Vec<[Key; 3]>) -> Self {
        Draw {
            texture,
            tris,
            tev: 1,
            wrap: 0x11,
            picture: None,
            overlay: None,
            look: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Mesh {
    pub name: String,
    pub positions: Vec<[f64; 3]>,
    pub normals: Vec<[f64; 3]>,
    pub uvs: Vec<[f64; 2]>,
    /// a second set, for a draw's `picture` or `overlay`
    pub uvs1: Vec<[f64; 2]>,
    /// a third set, for a draw's `overlay`
    pub uvs2: Vec<[f64; 2]>,
    pub draws: Vec<Draw>,
    pub tpl_names: Vec<String>,
    /// bone id this mesh hangs from (attached parts such as hands)
    pub attach: Option<u16>,
    /// per-vertex RGBA 0..1 (baked lighting, shadows)
    pub colors: Vec<[f64; 4]>,
}

impl Mesh {
    /// A mesh with no texture names, no attachment and no colours.
    pub fn new(
        name: impl Into<String>,
        positions: Vec<[f64; 3]>,
        normals: Vec<[f64; 3]>,
        uvs: Vec<[f64; 2]>,
        draws: Vec<Draw>,
    ) -> Self {
        Mesh {
            name: name.into(),
            positions,
            normals,
            uvs,
            uvs1: Vec::new(),
            uvs2: Vec::new(),
            draws,
            tpl_names: Vec::new(),
            attach: None,
            colors: Vec::new(),
        }
    }

    pub fn triangle_count(&self) -> usize {
        self.draws.iter().map(|d| d.tris.len()).sum()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub meshes: Vec<Mesh>,
}

impl Model {
    pub fn triangle_count(&self) -> usize {
        self.meshes.iter().map(Mesh::triangle_count).sum()
    }
}

// ------------------------------------------------------------- readers --

/// `count` bytes at `off`, or None when they are not all there.
fn take<const N: usize>(data: &[u8], off: usize) -> Option<[u8; N]> {
    data.get(off..off.checked_add(N)?)?.try_into().ok()
}

/// `struct.unpack_from` at `off`: an error when the bytes are not all there.
fn need<const N: usize>(data: &[u8], off: usize) -> Result<[u8; N]> {
    take::<N>(data, off)
        .ok_or_else(|| anyhow!("{N} bytes at {off:#x} are past the end of the data"))
}

fn n_u8(data: &[u8], off: usize) -> Result<u8> {
    Ok(need::<1>(data, off)?[0])
}

fn n_u16(data: &[u8], off: usize) -> Result<u16> {
    Ok(u16::from_be_bytes(need(data, off)?))
}

fn n_u32(data: &[u8], off: usize) -> Result<u32> {
    Ok(u32::from_be_bytes(need(data, off)?))
}

fn u8_at(data: &[u8], off: usize) -> Option<u8> {
    take::<1>(data, off).map(|b| b[0])
}

fn u16_at(data: &[u8], off: usize) -> Option<u16> {
    take::<2>(data, off).map(u16::from_be_bytes)
}

fn u32_at(data: &[u8], off: usize) -> Option<u32> {
    take::<4>(data, off).map(u32::from_be_bytes)
}

fn f32_at(data: &[u8], off: usize) -> Option<f32> {
    take::<4>(data, off).map(f32::from_be_bytes)
}

/// `N` big-endian f32 values at `off`, widened to f64 (`struct.unpack_from(">Nf")`).
fn f32s<const N: usize>(data: &[u8], off: usize) -> Option<[f64; N]> {
    let mut out = [0.0f64; N];
    for (i, v) in out.iter_mut().enumerate() {
        *v = f64::from(f32_at(data, off + 4 * i)?);
    }
    Some(out)
}

/// `data[off:off + n]`: the bytes there, clipped to the data the way a Python slice is.
fn clip(data: &[u8], off: usize, n: usize) -> &[u8] {
    let start = off.min(data.len());
    let end = off.saturating_add(n).min(data.len());
    &data[start..end]
}

/// Big-endian unsigned value of up to 4 bytes (`int.from_bytes(b, "big")`).
fn be_value(b: &[u8]) -> u32 {
    b.iter().fold(0u32, |v, &x| (v << 8) | u32::from(x))
}

// ----------------------------------------------------------- geometry --

/// Quantised component format: (bytes per component, signed). Unknown
/// formats are read as signed 16-bit, as c3.py does.
fn quant_format(fmt: u8) -> (usize, bool) {
    match fmt {
        0 => (1, false), // GX_U8
        1 => (1, true),  // GX_S8
        2 => (2, false), // GX_U16
        3 => (2, true),  // GX_S16
        4 => (4, true),  // GX_F32
        _ => (2, true),
    }
}

/// `count` vertex records of `W` components at `off`. A component past the
/// end of the data reads as 0.0.
fn array<const W: usize>(
    data: &[u8],
    off: usize,
    count: usize,
    quant: u8,
    ncomp: usize,
) -> Vec<[f64; W]> {
    let fmt = quant >> 4;
    let shift = quant & 0xF;
    let (size, signed) = quant_format(fmt);
    let stride = size * ncomp;
    let scale = f64::from(1u32 << shift);
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let base = off + i * stride;
        let mut comps = [0.0f64; W];
        for (c, slot) in comps.iter_mut().enumerate() {
            let start = base + c * size;
            let Some(b) = data.get(start..start + size) else {
                continue;
            };
            *slot = if fmt == 4 {
                f64::from(f32::from_bits(be_value(b)))
            } else {
                let raw = i64::from(be_value(b));
                let bits = 8 * size as u32;
                let v = if signed && raw & (1i64 << (bits - 1)) != 0 {
                    raw - (1i64 << bits)
                } else {
                    raw
                };
                v as f64 / scale
            };
        }
        out.push(comps);
    }
    out
}

/// Where each vertex attribute sits inside one vertex record.
#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    pub stride: usize,
    /// (offset, size) of each index; size 0 = absent
    pub pos: (usize, usize),
    pub norm: (usize, usize),
    pub uv: (usize, usize),
    pub uv1: (usize, usize),
    pub uv2: (usize, usize),
    pub col: (usize, usize),
}

pub fn vertex_layout(setting: u32) -> Layout {
    let sizes: Vec<usize> = (0..13)
        .map(|j| match (setting >> (j * 2)) & 3 {
            2 => 1,
            3 => 2,
            _ => 0,
        })
        .collect();
    let offs: Vec<usize> = (0..13).map(|k| sizes[..k].iter().sum()).collect();
    Layout {
        stride: sizes.iter().sum(),
        pos: (offs[1], sizes[1]),
        norm: (offs[2], sizes[2]),
        uv: (offs[5], sizes[5]),
        uv1: (offs[6], sizes[6]),
        uv2: (offs[7], sizes[7]),
        col: (offs[3], sizes[3]),
    }
}

#[derive(Clone, Copy)]
enum ColorFmt {
    Rgb565,
    Rgb8,
    Rgbx8,
    Rgba4,
    Rgba6,
    Rgba8,
}

/// GX colour formats, in the order of GXCompType for colours: (size, decoder).
fn color_format(q: u8) -> (usize, ColorFmt) {
    match q >> 4 {
        0 => (2, ColorFmt::Rgb565),
        1 => (3, ColorFmt::Rgb8),
        2 => (4, ColorFmt::Rgbx8),
        3 => (2, ColorFmt::Rgba4),
        4 => (3, ColorFmt::Rgba6),
        _ => (4, ColorFmt::Rgba8),
    }
}

fn colors(data: &[u8], off: usize, count: usize, quant: u8) -> Vec<[f64; 4]> {
    let (size, fmt) = color_format(quant);
    let mut out = Vec::new();
    for i in 0..count {
        let Some(b) = data.get(off + i * size..off + i * size + size) else {
            break;
        };
        let c = match fmt {
            ColorFmt::Rgb565 => {
                let v = be_value(b);
                [
                    f64::from(v >> 11) / 31.0,
                    f64::from((v >> 5) & 63) / 63.0,
                    f64::from(v & 31) / 31.0,
                    1.0,
                ]
            }
            ColorFmt::Rgb8 | ColorFmt::Rgbx8 => [
                f64::from(b[0]) / 255.0,
                f64::from(b[1]) / 255.0,
                f64::from(b[2]) / 255.0,
                1.0,
            ],
            ColorFmt::Rgba4 => {
                let v = be_value(b);
                [
                    f64::from(v >> 12) / 15.0,
                    f64::from((v >> 8) & 15) / 15.0,
                    f64::from((v >> 4) & 15) / 15.0,
                    f64::from(v & 15) / 15.0,
                ]
            }
            ColorFmt::Rgba6 => {
                let v = be_value(b);
                [
                    f64::from(v >> 18) / 63.0,
                    f64::from((v >> 12) & 63) / 63.0,
                    f64::from((v >> 6) & 63) / 63.0,
                    f64::from(v & 63) / 63.0,
                ]
            }
            ColorFmt::Rgba8 => [
                f64::from(b[0]) / 255.0,
                f64::from(b[1]) / 255.0,
                f64::from(b[2]) / 255.0,
                f64::from(b[3]) / 255.0,
            ],
        };
        out.push(c);
    }
    out
}

/// The index stored at `spec` in a vertex record `v`; None when the attribute is absent.
/// A record cut short by the end of the data reads the bytes it has.
fn read_idx(v: &[u8], spec: (usize, usize)) -> Option<usize> {
    let (off, size) = spec;
    if size == 0 {
        None
    } else {
        Some(be_value(clip(v, off, size)) as usize)
    }
}

/// 24 bits that stand for a draw's textures and settings (FNV-1a), never 0.
fn look_code(settings: &[u32]) -> u32 {
    let bytes = settings.iter().flat_map(|v| v.to_be_bytes());
    let all = bytes.fold(0x811C_9DC5u32, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
    });
    ((all >> 24) ^ (all & 0xFF_FFFF)).max(1)
}

/// The drawing registers that a display list sets before it draws.
fn registers(data: &[u8], off: usize, length: usize) -> Result<Vec<u32>> {
    let mut out = Vec::new();
    for p in (off..off + length).step_by(5) {
        if n_u8(data, p)? != 0x61 {
            break;
        }
        out.push(n_u32(data, p + 1)?);
    }
    Ok(out)
}

/// The triangles of a display list of `length` bytes at `off`. Lines and
/// points are read past and dropped; an unknown command ends the list.
fn primitives(data: &[u8], off: usize, length: usize, layout: &Layout) -> Result<Vec<[Key; 3]>> {
    let mut tris = Vec::new();
    let end = off + length;
    let mut p = off;
    let stride = layout.stride;
    while p < end {
        let cmd = n_u8(data, p)?;
        p += 1;
        if cmd == 0x61 {
            p += 4;
            continue;
        }
        if cmd == 0x00 {
            continue;
        }
        let kind = cmd >> 3;
        if !matches!(kind, 0x10 | 0x12..=0x17) || stride == 0 {
            break; // unknown command: stop rather than mis-parse
        }
        let n = usize::from(n_u16(data, p)?);
        p += 2;
        let mut verts: Vec<Key> = Vec::with_capacity(n);
        for _ in 0..n {
            let v = clip(data, p, stride);
            p += stride;
            verts.push((
                read_idx(v, layout.pos),
                read_idx(v, layout.norm),
                read_idx(v, layout.uv),
                read_idx(v, layout.col),
            ));
        }
        match kind {
            0x10 => {
                // quads, split into two triangles each
                let mut i = 0;
                while i + 4 <= n {
                    let (a, b, c, d) = (verts[i], verts[i + 1], verts[i + 2], verts[i + 3]);
                    tris.push([a, b, c]);
                    tris.push([c, d, a]);
                    i += 4;
                }
            }
            0x12 => {
                let mut i = 0;
                while i + 3 <= n {
                    tris.push([verts[i], verts[i + 1], verts[i + 2]]);
                    i += 3;
                }
            }
            0x13 => {
                for i in 0..n.saturating_sub(2) {
                    let (a, b, c) = (verts[i], verts[i + 1], verts[i + 2]);
                    tris.push(if i % 2 == 0 { [a, b, c] } else { [c, b, a] });
                }
            }
            0x14 => {
                for i in 1..n.saturating_sub(1) {
                    tris.push([verts[0], verts[i], verts[i + 1]]);
                }
            }
            _ => {} // lines / points: ignored
        }
    }
    Ok(tris)
}

/// The GeoPalette at `base`, or None when there is none there.
pub fn parse_geopalette(data: &[u8], base: usize) -> Result<Option<Model>> {
    if base.saturating_add(20) > data.len() {
        return Ok(None);
    }
    let version = n_u32(data, base)?;
    let ndesc = n_u32(data, base + 12)?;
    let pdesc = n_u32(data, base + 16)?;
    // the stadium field packs of Wario Palace and Toy Field carry a version word of 0
    if (version != GEOPALETTE_VERSION && version != 0) || ndesc == 0 || ndesc > 512 || pdesc != 0x14
    {
        return Ok(None);
    }
    let mut meshes = Vec::new();
    for i in 0..ndesc as usize {
        let rec = base + pdesc as usize + i * 8;
        let pobj = n_u32(data, rec)? as usize;
        let pname = n_u32(data, rec + 4)? as usize;
        let name = if pname != 0 {
            cstr(data, base + pname)
        } else {
            format!("mesh{i}")
        };
        let dol = base + pobj;
        let ppos = n_u32(data, dol)? as usize;
        let pcol = n_u32(data, dol + 4)? as usize;
        let ptex = n_u32(data, dol + 8)? as usize;
        let plight = n_u32(data, dol + 12)? as usize;
        let pdisp = n_u32(data, dol + 16)? as usize;
        let ntex = usize::from(n_u8(data, dol + 20)?);
        let mut positions = Vec::new();
        let mut normals = Vec::new();
        let mut uvs = Vec::new();
        let mut uvs1 = Vec::new();
        let mut uvs2 = Vec::new();
        let mut cols = Vec::new();
        let mut tpl_names = Vec::new();
        if pcol != 0 {
            let a = n_u32(data, dol + pcol)? as usize;
            let cnt = usize::from(n_u16(data, dol + pcol + 4)?);
            let q = n_u8(data, dol + pcol + 6)?;
            cols = colors(data, dol + a, cnt, q);
        }
        if ppos != 0 {
            let a = n_u32(data, dol + ppos)? as usize;
            let cnt = usize::from(n_u16(data, dol + ppos + 4)?);
            let q = n_u8(data, dol + ppos + 6)?;
            let nc = usize::from(n_u8(data, dol + ppos + 7)?);
            positions = array::<3>(data, dol + a, cnt, q, nc);
        }
        if plight != 0 {
            let a = n_u32(data, dol + plight)? as usize;
            let cnt = usize::from(n_u16(data, dol + plight + 4)?);
            let q = n_u8(data, dol + plight + 6)?;
            let nc = usize::from(n_u8(data, dol + plight + 7)?);
            normals = array::<3>(data, dol + a, cnt, q, nc);
        }
        if ptex != 0 {
            for t in 0..ntex {
                let rec = dol + ptex + t * 16;
                let a = n_u32(data, rec)? as usize;
                let cnt = usize::from(n_u16(data, rec + 4)?);
                let q = n_u8(data, rec + 6)?;
                let nc = usize::from(n_u8(data, rec + 7)?);
                let pn = n_u32(data, rec + 8)? as usize;
                if pn != 0 && dol + pn < data.len() {
                    let nm = cstr(data, dol + pn);
                    if !nm.is_empty() && nm.bytes().all(|b| (0x20..0x7F).contains(&b)) {
                        tpl_names.push(nm);
                    }
                }
                match t {
                    0 => uvs = array::<2>(data, dol + a, cnt, q, nc),
                    1 => uvs1 = array::<2>(data, dol + a, cnt, q, nc),
                    2 => uvs2 = array::<2>(data, dol + a, cnt, q, nc),
                    _ => {}
                }
            }
        }
        let mut draws = Vec::new();
        if pdisp != 0 {
            let pstates = n_u32(data, dol + pdisp + 4)? as usize;
            let nstates = usize::from(n_u16(data, dol + pdisp + 8)?);
            let mut layout: Option<Layout> = None;
            // the texture, wrap modes and way of blending bound to the first three channels
            let mut bound: [Option<(usize, u32, TexBlend)>; 3] = [None; 3];
            let mut tev = 0;
            // every texture and the stages, as the states have them, and how many of the
            // textures the corners have coordinates for
            let mut channels = 0;
            let mut settings = [0; 18];
            for s in 0..nstates {
                let rec = dol + pstates + s * 16;
                let sid = n_u8(data, rec)?;
                let setting = n_u32(data, rec + 4)?;
                let plist = n_u32(data, rec + 8)? as usize;
                let blen = n_u32(data, rec + 12)? as usize;
                let flags = n_u32(data, rec)?;
                if sid == 1 {
                    let channel = (setting >> 13) as usize & 7;
                    settings[2 * channel..][..2].copy_from_slice(&[flags, setting]);
                    // the Chain Chomp's eyes and teeth clamp; most others repeat
                    if let Some(b) = bound.get_mut((setting >> 13) as usize & 7) {
                        let blend = match n_u16(data, rec + 2)? {
                            1 => TexBlend::Add,
                            2 => TexBlend::Subtract,
                            _ => TexBlend::Mix,
                        };
                        let texture = (setting & 0x1FFF) as usize;
                        *b = Some((texture, (setting >> 16) & 0xFF, blend));
                    }
                } else if sid == 2 {
                    layout = Some(vertex_layout(setting));
                    channels = (5..13).filter(|c| setting >> (2 * c) & 3 != 0).count();
                } else if sid == 3 {
                    settings[16..].copy_from_slice(&[flags, setting]);
                    tev = setting;
                }
                if let (true, Some(lay)) = (plist != 0, &layout) {
                    let tris = primitives(data, dol + plist, blen, lay)?;
                    if tris.is_empty() {
                        continue;
                    }
                    // each corner's place in the second or third set of coordinates
                    let corners = |set: usize| -> Result<Vec<[Option<usize>; 3]>> {
                        let other = Layout {
                            uv: if set == 1 { lay.uv1 } else { lay.uv2 },
                            ..lay.clone()
                        };
                        let tris = primitives(data, dol + plist, blen, &other)?;
                        Ok(tris.iter().map(|t| t.map(|v| v.2)).collect())
                    };
                    let layer = |set: usize| -> Result<Option<Layer>> {
                        let Some((texture, wrap, _)) = bound[set] else {
                            return Ok(None);
                        };
                        Ok(Some(Layer {
                            texture,
                            wrap,
                            grey: false,
                            set,
                            uvs: corners(set)?,
                        }))
                    };
                    let picture = match bound[1] {
                        Some((texture, wrap, _)) if tev & 0xFF == TEV_MASKED => Some(Picture {
                            texture,
                            wrap,
                            mask: None,
                            uvs: corners(1)?,
                        }),
                        _ => None,
                    };
                    let mut overlay = None;
                    if let Some((mask, over)) = overlay_channels(tev) {
                        let below = match mask {
                            Some(set) => layer(set)?,
                            None => None,
                        };
                        if let (Some(b), Some(picture)) = (bound[over], layer(over)?) {
                            // a mask that is not bound leaves nothing to say where the picture goes
                            if mask.is_none() || below.is_some() {
                                overlay = Some(Overlay {
                                    blend: b.2,
                                    picture,
                                    mask: below,
                                });
                            }
                        }
                    }
                    // the other channels hold what earlier surfaces left there
                    let mut look = settings[..2 * channels].to_vec();
                    look.extend(&settings[16..]);
                    look.extend(registers(data, dol + plist, blen)?);
                    let look = look_code(&look);
                    draws.push(Draw {
                        texture: bound[0].map(|b| b.0),
                        tris,
                        tev,
                        wrap: bound[0].map_or(0x11, |b| b.1),
                        picture,
                        overlay,
                        look,
                    });
                }
            }
        }
        meshes.push(Mesh {
            name,
            positions,
            normals,
            uvs,
            uvs1,
            uvs2,
            draws,
            tpl_names,
            attach: None,
            colors: cols,
        });
    }
    Ok(Some(Model { meshes }))
}

// ---------------------------------------------------------------- decals --
// The game paints markings, scuffs, shadows and lettering as extra draws lying
// exactly in the surface below them, in the order they should appear. GX just
// obeys that order; a depth buffer cannot separate identical depths, so the
// writer has to record which layer sits on top or the two tear into each other.

/// The order CPython iterates a `set` of non-negative ints in, after inserting
/// `keys` one at a time (hash(i) is i). Duplicates are dropped as in a set.
/// Mirrors CPython's open addressing: linear probes of nine, then perturbed
/// probes, and a resize to four times the count when the table is 3/5 full.
fn py_set_order(keys: impl IntoIterator<Item = usize>) -> Vec<usize> {
    const LINEAR_PROBES: usize = 9;
    const PERTURB_SHIFT: u32 = 5;
    const MIN_SIZE: usize = 8;

    fn insert_clean(table: &mut [Option<usize>], mask: usize, key: usize) {
        let mut i = key & mask;
        let mut perturb = key;
        loop {
            if table[i].is_none() {
                table[i] = Some(key);
                return;
            }
            if i + LINEAR_PROBES <= mask {
                for j in 1..=LINEAR_PROBES {
                    if table[i + j].is_none() {
                        table[i + j] = Some(key);
                        return;
                    }
                }
            }
            perturb >>= PERTURB_SHIFT;
            i = i.wrapping_mul(5).wrapping_add(1).wrapping_add(perturb) & mask;
        }
    }

    let mut table: Vec<Option<usize>> = vec![None; MIN_SIZE];
    let mut mask = MIN_SIZE - 1;
    let (mut fill, mut used) = (0usize, 0usize);
    for key in keys {
        let mut i = key & mask;
        let mut perturb = key;
        loop {
            let probes = if i + LINEAR_PROBES <= mask {
                LINEAR_PROBES
            } else {
                0
            };
            let mut free = None;
            let mut present = false;
            for (off, &entry) in table[i..=i + probes].iter().enumerate() {
                match entry {
                    None => {
                        free = Some(i + off);
                        break;
                    }
                    Some(k) if k == key => {
                        present = true;
                        break;
                    }
                    Some(_) => {}
                }
            }
            if present {
                break;
            }
            if let Some(slot) = free {
                table[slot] = Some(key);
                fill += 1;
                used += 1;
                if fill * 5 >= mask * 3 {
                    let minused = if used > 50_000 { used * 2 } else { used * 4 };
                    let mut size = MIN_SIZE;
                    while size <= minused {
                        size <<= 1;
                    }
                    let old = std::mem::replace(&mut table, vec![None; size]);
                    mask = size - 1;
                    for k in old.into_iter().flatten() {
                        insert_clean(&mut table, mask, k);
                    }
                }
                break;
            }
            perturb >>= PERTURB_SHIFT;
            i = i.wrapping_mul(5).wrapping_add(1).wrapping_add(perturb) & mask;
        }
    }
    table.into_iter().flatten().collect()
}

/// (normal, offset) when every vertex of a draw lies in one plane, else None.
/// The normal is sign-canonical so two coplanar draws compare equal whichever
/// way round they are wound.
fn plane_of(m: &Mesh, d: &Draw, eps: f64) -> Option<([f64; 3], f64)> {
    let n_pos = m.positions.len();
    // Python takes the vertices from a set, so the first point it uses (the one
    // the plane offset is measured from) follows the set's own order.
    let idx = py_set_order(
        d.tris
            .iter()
            .flatten()
            .filter_map(|v| v.0)
            .filter(|&i| i < n_pos),
    );
    if idx.len() < 3 {
        return None;
    }
    let pts: Vec<[f64; 3]> = idx.iter().map(|&i| m.positions[i]).collect();
    let mut best = 0.0f64;
    let mut normal: Option<[f64; 3]> = None;
    for tri in &d.tris {
        let p: Vec<[f64; 3]> = tri
            .iter()
            .filter_map(|v| v.0)
            .filter(|&i| i < n_pos)
            .map(|i| m.positions[i])
            .collect();
        if p.len() < 3 {
            continue;
        }
        let u = [p[1][0] - p[0][0], p[1][1] - p[0][1], p[1][2] - p[0][2]];
        let v = [p[2][0] - p[0][0], p[2][1] - p[0][1], p[2][2] - p[0][2]];
        let n = [
            u[1] * v[2] - u[2] * v[1],
            u[2] * v[0] - u[0] * v[2],
            u[0] * v[1] - u[1] * v[0],
        ];
        let ln = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).powf(0.5);
        if ln > best {
            best = ln;
            normal = Some([n[0] / ln, n[1] / ln, n[2] / ln]);
        }
    }
    let mut normal = normal.filter(|_| best > 0.0)?;
    if normal
        .iter()
        .find(|c| c.abs() > 1e-6)
        .copied()
        .unwrap_or(1.0)
        < 0.0
    {
        normal = [-normal[0], -normal[1], -normal[2]];
    }
    let dot = |q: &[f64; 3]| py_sum((0..3).map(|k| normal[k] * q[k]));
    let off = dot(&pts[0]);
    for q in &pts {
        if (dot(q) - off).abs() > eps {
            return None;
        }
    }
    Some((normal, off))
}

/// How many earlier draws of this mesh already lie in each draw's own plane:
/// 0 for a surface, 1 upwards for the layers painted onto it.
pub fn decal_levels(m: &Mesh) -> Vec<usize> {
    if m.positions.is_empty() || m.draws.len() < 2 {
        return vec![0; m.draws.len()];
    }
    let extent = (0..3)
        .map(|k| {
            let hi = m
                .positions
                .iter()
                .map(|p| p[k])
                .fold(f64::NEG_INFINITY, f64::max);
            let lo = m
                .positions
                .iter()
                .map(|p| p[k])
                .fold(f64::INFINITY, f64::min);
            hi - lo
        })
        .fold(f64::NEG_INFINITY, f64::max);
    let eps = extent.max(1.0) * 1e-4;
    let mut planes: Vec<([f64; 3], f64)> = Vec::new();
    let mut out = Vec::with_capacity(m.draws.len());
    for d in &m.draws {
        let pl = if d.tris.is_empty() {
            None
        } else {
            plane_of(m, d, eps)
        };
        let mut level = 0;
        if let Some((n, off)) = pl {
            for (pn, poff) in &planes {
                let dot = py_sum((0..3).map(|k| n[k] * pn[k]));
                if dot.abs() > 0.9999 && (off - poff).abs() <= eps {
                    level += 1;
                }
            }
            planes.push((n, off));
        }
        out.push(level);
    }
    out
}

/// The mesh no bone carries and that actually draws: the body the skin file
/// deforms. Attached parts such as hands hang off a bone instead.
pub fn skinned_mesh_index(model: &Model, bones: &[Bone]) -> Option<usize> {
    let attached: HashSet<u16> = bones.iter().filter_map(|b| b.geo).collect();
    model.meshes.iter().enumerate().find_map(|(i, m)| {
        let carried = u16::try_from(i).is_ok_and(|i| attached.contains(&i));
        (!carried && !m.positions.is_empty() && m.draws.iter().any(|d| !d.tris.is_empty()))
            .then_some(i)
    })
}

// ------------------------------------------------------------- actors --

#[derive(Debug, Clone, PartialEq)]
pub struct Bone {
    pub offset: u32,
    pub id: u16,
    /// offset, 0 = root
    pub parent: u32,
    pub geo: Option<u16>,
    pub inherit: bool,
    pub scale: [f64; 3],
    pub quat: [f64; 4],
    pub trans: [f64; 3],
    pub world: Option<Mat4>,
    /// offset of the first child (DSBranch), 0 = none
    pub children: u32,
    /// offset of the next sibling, 0 = none
    pub next: u32,
    /// the game draws shadows on its mesh (`ACT_BONE_SHADOW_MASK`)
    pub shadows: bool,
}

/// NUL-terminated name at `off`, at most 128 bytes, as c3.py's `_cstr`: ASCII,
/// else Shift-JIS (cp932; the artists named some objects in Japanese), else
/// one U+FFFD per non-ASCII byte.
pub fn cstr(data: &[u8], off: usize) -> String {
    const LIMIT: usize = 128;
    let start = off.min(data.len());
    let stop = off.saturating_add(LIMIT).min(data.len());
    let window = &data[start..stop];
    let raw = match window.iter().position(|&b| b == 0) {
        Some(i) => &window[..i],
        None => window,
    };
    if raw.is_ascii() {
        return raw.iter().map(|&b| char::from(b)).collect();
    }
    decode_cp932(raw).unwrap_or_else(|| {
        raw.iter()
            .map(|&b| if b < 0x80 { char::from(b) } else { '\u{FFFD}' })
            .collect()
    })
}

/// Strict cp932 decode, as Python's codec does it: None when any byte sequence
/// is not valid. Single bytes are read here (Python maps 0x80 to U+0080, 0xA0
/// and 0xFD-0xFF to private-use code points, which the WHATWG Shift_JIS table
/// used by encoding_rs rejects); lead bytes take their trail from encoding_rs,
/// which agrees with the cp932 codec on every two-byte sequence.
fn decode_cp932(raw: &[u8]) -> Option<String> {
    let mut out = String::with_capacity(raw.len());
    let mut i = 0;
    while let Some(&b) = raw.get(i) {
        let c = match b {
            0x00..=0x7F => char::from(b),
            0x80 => '\u{0080}',
            0xA1..=0xDF => char::from_u32(0xFF61 + u32::from(b - 0xA1))?,
            0xA0 => '\u{F8F0}',
            0xFD => '\u{F8F1}',
            0xFE => '\u{F8F2}',
            0xFF => '\u{F8F3}',
            0x81..=0x9F | 0xE0..=0xFC => {
                let pair = raw.get(i..i + 2)?;
                let text = encoding_rs::SHIFT_JIS
                    .decode_without_bom_handling_and_without_replacement(pair)?;
                i += 2;
                out.push_str(&text);
                continue;
            }
        };
        out.push(c);
        i += 1;
    }
    Some(out)
}

pub fn is_actor(data: &[u8], base: usize) -> bool {
    if base + 0x20 > data.len() {
        return false;
    }
    let (Some(v), Some(off), Some(root), Some(nb)) = (
        u32_at(data, base),
        u32_at(data, base + 8),
        u32_at(data, base + 12),
        u16_at(data, base + 6),
    ) else {
        return false;
    };
    // Wario Palace's and Toy Field's park actors carry a version word of 0, as
    // their GeoPalettes do...
    let nb = nb as usize;
    let sane = root == 0x20 && 0 < nb && nb < 512 && base + 0x20 + nb * 0x1C <= data.len();
    if v == 0 {
        // ...and a stale pointer where the 0xC belongs; the first bone's control offset vouches for it
        let ctrl = if sane {
            u32_at(data, base + 0x20).unwrap_or(0) as usize
        } else {
            0
        };
        return sane
            && 0x20 + nb * 0x1C <= ctrl
            && ctrl < 0x10000
            && base + ctrl + 44 <= data.len();
    }
    v == ACT_VERSION && off == 0xC && sane
}

/// The bones of the actor at `base` in file order, with their world matrices.
/// None where c3.py would raise (a control offset past the data).
pub fn parse_actor(data: &[u8], base: usize) -> Option<Vec<Bone>> {
    if !is_actor(data, base) {
        return None;
    }
    let nb = u16_at(data, base + 6)? as usize;
    let mut bones = Vec::with_capacity(nb);
    for i in 0..nb {
        let off = 0x20 + i * 0x1C;
        let ctrl = u32_at(data, base + off)? as usize;
        let nxt = u32_at(data, base + off + 8)?;
        let parent = u32_at(data, base + off + 12)?;
        let child = u32_at(data, base + off + 16)?;
        let geo = u16_at(data, base + off + 20)?;
        let bid = u16_at(data, base + off + 22)?;
        let inh = u8_at(data, base + off + 24)?;
        let typ = u8_at(data, base + ctrl)?;
        let mut scale = f32s::<3>(data, base + ctrl + 4)?;
        let mut quat = f32s::<4>(data, base + ctrl + 16)?;
        let mut trans = f32s::<3>(data, base + ctrl + 32)?;
        if typ & 1 == 0 {
            scale = [1.0, 1.0, 1.0];
        }
        if typ & 4 == 0 {
            quat = [0.0, 0.0, 0.0, 1.0];
        }
        if typ & 8 == 0 {
            trans = [0.0, 0.0, 0.0];
        }
        bones.push(Bone {
            offset: off as u32,
            id: bid,
            parent,
            geo: if geo == 0xFFFF { None } else { Some(geo) },
            inherit: inh != 0,
            scale,
            quat,
            trans,
            world: None,
            children: child,
            next: nxt,
            shadows: u8_at(data, base + off + 27)? & 0x18 != 0,
        });
    }
    compute_world(&mut bones);
    Some(bones)
}

fn srt(b: &Bone) -> Mat4 {
    let [x, y, z, w] = b.quat;
    let [sx, sy, sz] = b.scale;
    let r = [
        [
            1.0 - 2.0 * (y * y + z * z),
            2.0 * (x * y - z * w),
            2.0 * (x * z + y * w),
        ],
        [
            2.0 * (x * y + z * w),
            1.0 - 2.0 * (x * x + z * z),
            2.0 * (y * z - x * w),
        ],
        [
            2.0 * (x * z - y * w),
            2.0 * (y * z + x * w),
            1.0 - 2.0 * (x * x + y * y),
        ],
    ];
    let mut m = [[0.0; 4]; 4];
    for (i, row) in m.iter_mut().take(3).enumerate() {
        *row = [r[i][0] * sx, r[i][1] * sy, r[i][2] * sz, b.trans[i]];
    }
    m[3] = [0.0, 0.0, 0.0, 1.0];
    m
}

/// Matrix product, each entry summed as Python's `sum()` does.
pub fn mul(a: &Mat4, b: &Mat4) -> Mat4 {
    let mut m = [[0.0; 4]; 4];
    for (i, row) in m.iter_mut().enumerate() {
        for (j, cell) in row.iter_mut().enumerate() {
            *cell = py_sum((0..4).map(|k| a[i][k] * b[k][j]));
        }
    }
    m
}

/// Shared state for the world-matrix walk.
struct WorldWalk<'a> {
    local: &'a [Mat4],
    parent: &'a [Option<usize>],
    inherit: &'a [bool],
    memo: Vec<Option<Mat4>>,
    /// bones on the current walk up the parent chain
    busy: Vec<bool>,
}

impl WorldWalk<'_> {
    /// World matrix of bone `i`, memoised. A busy parent is a cycle in the
    /// file: the bone then uses its own local matrix, where c3.py recursed forever.
    fn resolve(&mut self, i: usize) -> Mat4 {
        if let Some(w) = self.memo.get(i).copied().flatten() {
            return w;
        }
        if let Some(flag) = self.busy.get_mut(i) {
            *flag = true;
        }
        let own = self.local.get(i).copied().unwrap_or([[0.0; 4]; 4]);
        let parent = self.parent.get(i).copied().flatten();
        let inherit = self.inherit.get(i).copied().unwrap_or(false);
        let w = match parent {
            Some(p) if inherit && !self.busy.get(p).copied().unwrap_or(true) => {
                let pw = self.resolve(p);
                mul(&pw, &own)
            }
            _ => own,
        };
        if let Some(flag) = self.busy.get_mut(i) {
            *flag = false;
        }
        if let Some(slot) = self.memo.get_mut(i) {
            *slot = Some(w);
        }
        w
    }
}

/// Fill in every bone's world matrix from its parent chain.
pub fn compute_world(bones: &mut [Bone]) {
    let index: HashMap<u32, usize> = bones
        .iter()
        .enumerate()
        .map(|(i, b)| (b.offset, i))
        .collect();
    let local: Vec<Mat4> = bones.iter().map(srt).collect();
    let parent: Vec<Option<usize>> = bones
        .iter()
        .map(|b| {
            if b.parent != 0 {
                index.get(&b.parent).copied()
            } else {
                None
            }
        })
        .collect();
    let inherit: Vec<bool> = bones.iter().map(|b| b.inherit).collect();
    let mut walk = WorldWalk {
        local: &local,
        parent: &parent,
        inherit: &inherit,
        memo: vec![None; bones.len()],
        busy: vec![false; bones.len()],
    };
    for i in 0..bones.len() {
        walk.resolve(i);
    }
    for (b, w) in bones.iter_mut().zip(walk.memo) {
        b.world = w;
    }
}

/// The root bone that actually carries the hierarchy (has children).
pub fn skeleton_root(bones: &[Bone]) -> Option<&Bone> {
    let parents: HashSet<u32> = bones
        .iter()
        .filter(|b| b.parent != 0)
        .map(|b| b.parent)
        .collect();
    let roots: Vec<&Bone> = bones.iter().filter(|b| b.parent == 0).collect();
    roots
        .iter()
        .copied()
        .find(|r| parents.contains(&r.offset))
        .or_else(|| roots.first().copied())
}

/// Move each mesh into actor space using its bone's world matrix. Meshes no
/// bone points at (skinned bodies such as mario_body) are already stored in
/// actor space and are left alone.
pub fn apply_actor(model: &mut Model, bones: &[Bone]) {
    for (i, m) in model.meshes.iter_mut().enumerate() {
        let b = bones
            .iter()
            .find(|b| b.geo.is_some_and(|g| usize::from(g) == i));
        if let Some(w) = b.and_then(|b| b.world) {
            m.positions = m.positions.iter().map(|&p| xform(&w, p, 1.0)).collect();
            m.normals = m.normals.iter().map(|&n| unit(xform(&w, n, 0.0))).collect();
        }
        // actor space has the character standing along -Y; turn it upright
        // (180 degrees about X keeps the winding intact)
        m.positions = m.positions.iter().map(|&[x, y, z]| [x, -y, -z]).collect();
        m.normals = m.normals.iter().map(|&[x, y, z]| [x, -y, -z]).collect();
    }
}

pub fn xform(m: &Mat4, v: [f64; 3], w: f64) -> [f64; 3] {
    let [x, y, z] = v;
    let mut out = [0.0; 3];
    for (i, o) in out.iter_mut().enumerate() {
        *o = m[i][0] * x + m[i][1] * y + m[i][2] * z + m[i][3] * w;
    }
    out
}

/// Inverse of an affine 4x4 (rows = [R|t] and [0 0 0 1]).
pub fn invert(m: &Mat4) -> Mat4 {
    let a = [
        [m[0][0], m[0][1], m[0][2]],
        [m[1][0], m[1][1], m[1][2]],
        [m[2][0], m[2][1], m[2][2]],
    ];
    let det = a[0][0] * (a[1][1] * a[2][2] - a[1][2] * a[2][1])
        - a[0][1] * (a[1][0] * a[2][2] - a[1][2] * a[2][0])
        + a[0][2] * (a[1][0] * a[2][1] - a[1][1] * a[2][0]);
    if det.abs() < 1e-12 {
        return IDENTITY;
    }
    let inv = [
        [
            (a[1][1] * a[2][2] - a[1][2] * a[2][1]) / det,
            (a[0][2] * a[2][1] - a[0][1] * a[2][2]) / det,
            (a[0][1] * a[1][2] - a[0][2] * a[1][1]) / det,
        ],
        [
            (a[1][2] * a[2][0] - a[1][0] * a[2][2]) / det,
            (a[0][0] * a[2][2] - a[0][2] * a[2][0]) / det,
            (a[0][2] * a[1][0] - a[0][0] * a[1][2]) / det,
        ],
        [
            (a[1][0] * a[2][1] - a[1][1] * a[2][0]) / det,
            (a[0][1] * a[2][0] - a[0][0] * a[2][1]) / det,
            (a[0][0] * a[1][1] - a[0][1] * a[1][0]) / det,
        ],
    ];
    let t = [m[0][3], m[1][3], m[2][3]];
    let mut out = IDENTITY;
    for (row, inv_row) in out.iter_mut().zip(inv.iter()).take(3) {
        row[..3].copy_from_slice(inv_row);
        row[3] = -py_sum((0..3).map(|k| inv_row[k] * t[k]));
    }
    out[3] = [0.0, 0.0, 0.0, 1.0];
    out
}

/// A unit vector; a vector too short to normalise becomes +Y.
pub fn unit(n: [f64; 3]) -> [f64; 3] {
    let [x, y, z] = n;
    let l = (x * x + y * y + z * z).powf(0.5);
    if l > 1e-9 {
        [x / l, y / l, z / l]
    } else {
        [0.0, 1.0, 0.0]
    }
}

/// Column-major little-endian f32 bytes of a matrix (glTF's layout).
pub fn mtx_column_major(m: &Mat4) -> Vec<u8> {
    let mut out = Vec::with_capacity(64);
    for c in 0..4 {
        for row in m.iter() {
            out.extend_from_slice(&(row[c] as f32).to_le_bytes());
        }
    }
    out
}

#[cfg(test)]
#[allow(clippy::approx_constant)] // the fixtures carry the game's own 14-bit quaternion values
pub(crate) mod tests {
    use super::*;
    use crate::anim::{bone_order, is_bank, parse_bank};

    fn bone(
        offset: u32,
        parent: u32,
        scale: [f64; 3],
        quat: [f64; 4],
        trans: [f64; 3],
        geo: Option<u16>,
    ) -> Bone {
        Bone {
            offset,
            id: offset as u16,
            parent,
            geo,
            inherit: true,
            scale,
            quat,
            trans,
            world: None,
            children: 0,
            shadows: false,
            next: 0,
        }
    }

    fn ident() -> [f64; 4] {
        [0.0, 0.0, 0.0, 1.0]
    }

    fn u32b(v: u32) -> Vec<u8> {
        v.to_be_bytes().to_vec()
    }

    fn u16b(v: u16) -> Vec<u8> {
        v.to_be_bytes().to_vec()
    }

    fn f32b(v: f32) -> Vec<u8> {
        v.to_be_bytes().to_vec()
    }

    fn cat(parts: &[Vec<u8>]) -> Vec<u8> {
        parts.concat()
    }

    fn hs(vals: &[i16]) -> Vec<u8> {
        vals.iter().flat_map(|v| v.to_be_bytes()).collect()
    }

    /// Three bones: root 0 at origin, child 1 translated (0, 1, 0), child 2 of 1 at (0, 1, 0).
    pub(crate) fn actor() -> Vec<u8> {
        let nb = 3u16;
        let ctrl_base = 0x20 + nb as u32 * 0x1C;
        let offs: Vec<u32> = (0..3).map(|i| 0x20 + i * 0x1C).collect();
        // (parent offset, first child offset, translation)
        let specs = [
            (0u32, offs[1], [0.0f32, 0.0, 0.0]),
            (offs[0], offs[2], [0.0, 1.0, 0.0]),
            (offs[1], 0, [0.0, 1.0, 0.0]),
        ];
        let mut out = cat(&[
            u32b(ACT_VERSION),
            u16b(0),
            u16b(nb),
            u32b(0xC),
            u32b(0x20),
            u32b(0),
            u16b(0),
            u16b(0),
            u32b(0),
            u32b(0),
        ]);
        for (i, (parent, child, _)) in specs.iter().enumerate() {
            out.extend(cat(&[
                u32b(ctrl_base + i as u32 * 0x34),
                u32b(0),
                u32b(0),
                u32b(*parent),
                u32b(*child),
                u16b(0xFFFF),
                u16b(i as u16),
                vec![1, 0],
                u16b(0),
            ]));
        }
        for (_, _, trans) in specs.iter() {
            let mut c = vec![0xD, 0, 0, 0];
            for v in [1.0f32, 1.0, 1.0, 0.0, 0.0, 0.0, 1.0] {
                c.extend(f32b(v));
            }
            for v in trans {
                c.extend(f32b(*v));
            }
            c.extend(vec![0u8; 0x34 - 4 - 40]);
            out.extend(c);
        }
        out
    }

    /// Two-sequence bank for the tests (see anim.rs for the layout).
    pub(crate) fn bank() -> Vec<u8> {
        let seqs = 0x18u32;
        let tracks = seqs + 12;
        let kf = tracks + 2 * 16;
        let settings = kf + 4 * 12;
        let mut out = cat(&[
            u32b(ACT_VERSION),
            u32b(seqs),
            u16b(0),
            u16b(1),
            u16b(2),
            u16b(4),
            u32b(0),
            u32b(0),
        ]);
        out.extend(cat(&[u32b(0), u32b(tracks), u16b(2), u16b(0)]));
        out.extend(cat(&[
            f32b(10.0),
            u32b(kf),
            u16b(2),
            u16b(1),
            vec![0x30, 8, 0x60, 1],
        ]));
        out.extend(cat(&[
            f32b(10.0),
            u32b(kf + 24),
            u16b(2),
            u16b(0),
            vec![0x3E, 9, 0x63, 1],
        ]));
        let s = 0.70710678f64;
        let q16 = |x: f64, y: f64, z: f64, w: f64| {
            [x, y, z, w]
                .iter()
                .flat_map(|v| ((v * 16384.0).round() as i16).to_be_bytes())
                .collect::<Vec<u8>>()
        };
        let settings_list = [
            (0.0f32, q16(0.0, 0.0, 0.0, 1.0)),
            (10.0, q16(0.0, 0.0, s, s)),
            (0.0, cat(&[q16(0.0, 0.0, 0.0, 1.0), hs(&[0, 0, 0])])),
            (10.0, cat(&[q16(0.0, 0.0, 0.0, 1.0), hs(&[16384, 0, 0])])),
        ];
        let mut body = Vec::new();
        let mut keys = Vec::new();
        for (t, setting) in settings_list {
            keys.extend(cat(&[f32b(t), u32b(settings + body.len() as u32), u32b(0)]));
            body.extend(setting);
        }
        out.extend(keys);
        out.extend(body);
        out
    }

    #[test]
    fn srt_identity() {
        let m = srt(&bone(0x20, 0, [1.0; 3], ident(), [0.0; 3], None));
        assert_eq!(
            m,
            [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0, 1.0]
            ]
        );
    }

    #[test]
    fn quaternion_rotation_and_chain() {
        let s = 0.5f64.sqrt();
        let root = bone(0x20, 0, [1.0; 3], [s, 0.0, 0.0, s], [0.0; 3], None); // +90 degrees about X
        let child = bone(0x3C, 0x20, [2.0; 3], ident(), [0.0, 1.0, 0.0], Some(0));
        let mut bones = vec![root, child];
        compute_world(&mut bones);
        let w = bones[1].world.expect("world");
        let [x, y, z] = xform(&w, [0.0; 3], 1.0);
        // the child sits 1 unit up its parent's Y, which the root rotates onto +Z
        assert!(x.abs() < 1e-6 && y.abs() < 1e-6 && (z - 1.0).abs() < 1e-6);
        // and its scale is inherited
        let [px, _, _] = xform(&w, [1.0, 0.0, 0.0], 0.0);
        assert!((px - 2.0).abs() < 1e-6);
    }

    #[test]
    fn apply_actor_moves_only_referenced_meshes() {
        let s = 0.5f64.sqrt();
        let root = bone(0x20, 0, [1.0; 3], [s, 0.0, 0.0, s], [0.0; 3], None);
        let head = bone(0x3C, 0x20, [0.5; 3], ident(), [0.0, 0.0, 3.0], Some(1));
        let mut bones = vec![root, head];
        compute_world(&mut bones);
        let body = Mesh::new(
            "body",
            vec![[0.0, -1.0, 0.0]],
            vec![[0.0, 1.0, 0.0]],
            vec![],
            vec![],
        );
        let hd = Mesh::new(
            "head",
            vec![[2.0, 0.0, 0.0]],
            vec![[1.0, 0.0, 0.0]],
            vec![],
            vec![],
        );
        let mut model = Model {
            meshes: vec![body, hd],
        };
        apply_actor(&mut model, &bones);
        // skinned body: untouched apart from the upright flip
        assert_eq!(model.meshes[0].positions[0], [0.0, 1.0, -0.0]);
        // head: scaled, translated, rotated by the chain, then flipped upright
        let [hx, hy, hz] = model.meshes[1].positions[0];
        assert!((hx - 1.0).abs() < 1e-6 && (hy - 3.0).abs() < 1e-6 && hz.abs() < 1e-6);
    }

    #[test]
    fn vertex_layout_offsets() {
        let lay = vertex_layout(0x0000_2C3C);
        assert_eq!(lay.stride, 7);
        assert_eq!((lay.pos, lay.norm, lay.uv), ((0, 2), (2, 2), (4, 2)));
    }

    #[test]
    fn primitives_strip_and_quads() {
        let lay = Layout {
            stride: 1,
            pos: (0, 1),
            norm: (0, 0),
            uv: (0, 0),
            uv1: (0, 0),
            uv2: (0, 0),
            col: (0, 0),
        };
        let data = [
            0x98, 0, 4, 0, 1, 2, 3, 0x80, 0, 4, 4, 5, 6, 7, 0x00, 0x61, 1, 2, 3, 4,
        ];
        let tris = primitives(&data, 0, data.len(), &lay).expect("parse");
        assert_eq!(tris.len(), 2 + 2);
        assert_eq!(tris[0][0].0, Some(0));
        assert_eq!(tris[1][0].0, Some(3)); // strip alternates winding: (0,1,2), (3,2,1)
        assert_eq!(tris[2][0].0, Some(4));
        assert_eq!(tris[3][0].0, Some(6)); // quad split
    }

    #[test]
    fn primitives_past_the_end_is_an_error() {
        let lay = Layout {
            stride: 1,
            pos: (0, 1),
            norm: (0, 0),
            uv: (0, 0),
            uv1: (0, 0),
            uv2: (0, 0),
            col: (0, 0),
        };
        assert!(primitives(&[0x98, 0], 0, 2, &lay).is_err());
    }

    /// A model of one object with a position, two sets of texture coordinates and these
    /// display states, each drawing the triangle of corners 0, 1, 2 when its flag is set.
    fn palette(states: &[(u8, u32, bool)]) -> Vec<u8> {
        const OBJ: usize = 0x20;
        let mut d = vec![0u8; 0x100 + states.len() * 16];
        let mut put = |at: usize, b: &[u8]| d[at..at + b.len()].copy_from_slice(b);
        let word = |v: usize| (v as u32).to_be_bytes();
        put(0, &GEOPALETTE_VERSION.to_be_bytes());
        put(12, &word(1));
        put(16, &word(0x14));
        put(0x14, &word(OBJ));
        // offsets from the object: positions, colours, textures, normals, display list
        for (i, at) in [0x20, 0, 0x28, 0, 0x48].into_iter().enumerate() {
            put(OBJ + i * 4, &word(at));
        }
        put(OBJ + 20, &[2]);
        // every array is the same three rows of u8 values, no fraction bits
        put(OBJ + 0x20, &[0, 0, 0, 0x60, 0, 3, 0, 3]);
        put(OBJ + 0x28, &[0, 0, 0, 0x60, 0, 3, 0, 2]);
        put(OBJ + 0x38, &[0, 0, 0, 0x60, 0, 3, 0, 2]);
        put(OBJ + 0x48 + 4, &word(0xE0));
        put(OBJ + 0x48 + 8, &[0, states.len() as u8]);
        put(OBJ + 0x60, &[0, 0, 0, 1, 0, 0, 0, 1, 0]);
        // position, first and second texture coordinate of each corner
        put(OBJ + 0x70, &[0x90, 0, 3, 0, 0, 2, 1, 1, 1, 2, 2, 0]);
        for (i, &(id, setting, drawn)) in states.iter().enumerate() {
            let at = OBJ + 0xE0 + i * 16;
            put(at, &[id]);
            put(at + 4, &setting.to_be_bytes());
            if drawn {
                put(at + 8, &word(0x70));
                put(at + 12, &word(12));
            }
        }
        d
    }

    #[test]
    fn a_masked_draw_keeps_the_picture_bound_before_it() {
        let texture = |index: u32, channel: u32, wrap: u32| index | channel << 13 | wrap << 16;
        let m = parse_geopalette(
            &palette(&[
                (2, 0x2808, false), // u8 position, two u8 texture coordinates
                (3, 0xCA, false),
                (1, texture(17, 0, 0x00), false),
                (1, texture(6, 1, 0x11), true),
                (1, texture(15, 0, 0x01), true), // another mask, the same picture
                (3, 0x1, true),                  // one plain texture: the picture is not used
            ]),
            0,
        )
        .expect("parse")
        .expect("model");
        let mesh = &m.meshes[0];
        assert_eq!((mesh.uvs.len(), mesh.uvs1.len()), (3, 3));
        let picture = Picture {
            texture: 6,
            wrap: 0x11,
            mask: None,
            uvs: vec![[Some(2), Some(1), Some(0)]],
        };
        let got: Vec<_> = mesh
            .draws
            .iter()
            .map(|d| (d.texture, d.wrap, d.picture.clone()))
            .collect();
        assert_eq!(
            got,
            [
                (Some(17), 0x00, Some(picture.clone())),
                (Some(15), 0x01, Some(picture)),
                (Some(15), 0x01, None),
            ]
        );
    }

    #[test]
    fn a_draw_keeps_what_it_lays_over_its_texture() {
        let m = parse_geopalette(
            &palette(&[
                (2, 0x2808, false), // u8 position, two u8 texture coordinates
                (1, 3 | 0x11 << 16, false),
                (1, 8 | 1 << 13, false),
                (3, 0x71, true),
                (3, 0x1, true),
                (3, 0x761, true), // the picture's own channel has nothing bound
            ]),
            0,
        )
        .expect("parse")
        .expect("model");
        let over = Overlay {
            blend: TexBlend::Mix,
            picture: Layer {
                texture: 8,
                wrap: 0,
                grey: false,
                set: 1,
                uvs: vec![[Some(2), Some(1), Some(0)]],
            },
            mask: None,
        };
        let got: Vec<_> = m.meshes[0]
            .draws
            .iter()
            .map(|d| (d.texture, d.overlay.clone()))
            .collect();
        assert_eq!(
            got,
            [(Some(3), Some(over)), (Some(3), None), (Some(3), None)]
        );
    }

    #[test]
    fn the_stages_say_which_channels_an_overlay_uses() {
        assert_eq!(overlay_channels(0x71), Some((None, 1)));
        assert_eq!(overlay_channels(0x764), Some((Some(1), 2)));
        assert_eq!(overlay_channels(0x7CA), Some((None, 2)));
        for plain in [0x1, 0x5, 0x11, 0xCA, 0x61] {
            assert_eq!(overlay_channels(plain), None);
        }
    }

    fn flat_mesh(heights: &[f64]) -> Mesh {
        // one horizontal quad per height, each drawn over its own four positions
        let mut positions = Vec::new();
        let mut draws = Vec::new();
        for (tex, &y) in heights.iter().enumerate() {
            let b = positions.len();
            positions.extend([
                [0.0, y, 0.0],
                [10.0, y, 0.0],
                [10.0, y, 10.0],
                [0.0, y, 10.0],
            ]);
            let v: Vec<Key> = (0..4).map(|i| (Some(b + i), None, None, None)).collect();
            draws.push(Draw::new(
                Some(tex),
                vec![[v[0], v[1], v[2]], [v[0], v[2], v[3]]],
            ));
        }
        Mesh::new("m", positions, vec![], vec![], draws)
    }

    #[test]
    fn set_order_matches_cpython() {
        // list({9, 1, 17}) and list({8, 16, 0, 24, 3, 11, 40, 2, 5}) in Python
        assert_eq!(py_set_order([9, 1, 17]), vec![9, 1, 17]);
        assert_eq!(
            py_set_order([8, 16, 0, 24, 3, 11, 40, 2, 5]),
            vec![0, 2, 3, 5, 8, 40, 11, 16, 24]
        );
        assert_eq!(py_set_order([4, 4, 2]), vec![2, 4]);
    }

    #[test]
    fn decal_levels_stack_coplanar_draws() {
        // markings painted into a surface share its plane; the depth buffer cannot
        // separate them, so the writer records which layer each one is
        assert_eq!(decal_levels(&flat_mesh(&[0.0, 0.0, 0.0])), vec![0, 1, 2]);
        assert_eq!(decal_levels(&flat_mesh(&[0.0, 5.0, 9.0])), vec![0, 0, 0]);
        // a plane is matched whichever way the later draw is wound
        let mut m = flat_mesh(&[0.0, 0.0]);
        m.draws[1].tris = m.draws[1].tris.iter().map(|t| [t[2], t[1], t[0]]).collect();
        assert_eq!(decal_levels(&m), vec![0, 1]);
    }

    #[test]
    fn invert_round_trips() {
        let m: Mat4 = [
            [0.0, -1.0, 0.0, 3.0],
            [1.0, 0.0, 0.0, -2.0],
            [0.0, 0.0, 2.0, 1.0],
            [0.0, 0.0, 0.0, 1.0],
        ];
        let ident = mul(&m, &invert(&m));
        for (i, row) in ident.iter().enumerate() {
            for (j, &v) in row.iter().enumerate() {
                let want = if i == j { 1.0 } else { 0.0 };
                assert!((v - want).abs() < 1e-12);
            }
        }
    }

    #[test]
    fn unit_of_a_zero_vector_is_up() {
        assert_eq!(unit([0.0, 0.0, 0.0]), [0.0, 1.0, 0.0]);
        let u = unit([0.0, 3.0, 4.0]);
        assert!((u[1] - 0.6).abs() < 1e-12 && (u[2] - 0.8).abs() < 1e-12);
    }

    #[test]
    fn actor_tree_order() {
        let data = actor();
        let bones = parse_actor(&data, 0).expect("actor");
        let ids: Vec<u16> = bone_order(&bones).iter().map(|b| b.id).collect();
        assert_eq!(ids, vec![0, 1, 2]);
        assert_eq!(bones[2].world.expect("world")[1][3], 2.0);
        assert!(is_actor(&data, 0) && !is_bank(&data, 0));
        assert_eq!(parse_bank(&bank(), 0).expect("bank").sequences.len(), 1);
    }

    #[test]
    fn skeleton_root_prefers_a_root_with_children() {
        let bones = vec![
            bone(0x20, 0, [1.0; 3], ident(), [0.0; 3], None), // a root with no children
            bone(0x40, 0x60, [1.0; 3], ident(), [0.0; 3], None), // child of 0x60
            bone(0x60, 0, [1.0; 3], ident(), [0.0; 3], None), // a root with a child
        ];
        assert_eq!(skeleton_root(&bones).map(|b| b.offset), Some(0x60));
    }

    #[test]
    fn cstr_reads_ascii_and_shift_jis() {
        assert_eq!(cstr(b"boat\0junk", 0), "boat");
        // ボート (boat) in Shift-JIS
        assert_eq!(cstr(&[0x83, 0x7B, 0x81, 0x5B, 0x83, 0x67, 0], 0), "ボート");
        // 0x80 is U+0080 in cp932, and a lead byte with a bad trail is invalid:
        // then one replacement character per non-ASCII byte
        assert_eq!(cstr(&[b'a', 0x80, 0xFF, 0], 0), "a\u{0080}\u{F8F3}");
        assert_eq!(cstr(&[b'a', 0x81, b' ', 0], 0), "a\u{FFFD} ");
        assert_eq!(cstr(b"abc", 10), "");
    }

    #[test]
    fn vertex_colours_decode_by_format() {
        // rgba8 white, half-alpha
        assert_eq!(
            colors(&[255, 255, 255, 128], 0, 1, 0x50),
            vec![[1.0, 1.0, 1.0, 128.0 / 255.0]]
        );
        // a short tail stops the list
        assert_eq!(colors(&[255, 255, 255, 255, 1], 0, 2, 0x50).len(), 1);
    }
}
