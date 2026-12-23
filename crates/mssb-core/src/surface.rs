//! The triangles of a model with everything the console draws them with, and models made of them.
//!
//! [`surfaces`] takes an object of `geo.rs` apart: one surface per display list as a rule, with the values
//! at each corner and the [`Look`] it is drawn with. [`build`] makes an object of surfaces: it
//! finds the values that corners share, picks number formats, and joins the triangles into strips.

use std::collections::HashMap;

use anyhow::{bail, ensure, Context, Result};

use crate::geo::{Array, Command, Coords, Object, State};

/// The vertex attributes in the console's order: the position's matrix, the position, the normal,
/// two colours and eight sets of texture coordinates.
const ATTRIBUTES: usize = 13;
const POSITION: usize = 1;
const NORMAL: usize = 2;
const COLOR: usize = 3;
const COORDS: usize = 5;

/// How a surface is drawn: its textures, and the console's settings for joining them to the
/// lighting and to what was drawn before.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct Look {
    /// By channel: the display state's flags (how the texture blends) and its setting (the
    /// texture's index, the channel, the wrap modes and the filter). The channels a surface
    /// doesn't use stay bound from the surfaces before it, and are not listed.
    pub textures: Vec<(u16, u32)>,
    /// the value, flags and setting of the texture stages
    pub stages: (u8, u16, u32),
    /// drawing registers set at the start of the display list: culling, depth, blending
    pub registers: Vec<u32>,
}

impl Look {
    /// The texture on `channel`.
    pub fn texture(&self, channel: usize) -> Option<usize> {
        self.textures.get(channel).map(|t| (t.1 & 0x1FFF) as usize)
    }

    /// How many sets of coordinates the texture stages read. A texture on the next channel is
    /// a reflection or a highlight: the console works out where it goes from the normals.
    pub fn sets(&self) -> usize {
        let mut n = 0;
        for shift in (0..32).step_by(4) {
            match self.stages.2 >> shift & 0xF {
                // 5 draws the lighting alone and is always the last
                0 | 5 => break,
                8 => n += 2,
                _ => n += 1,
            }
            if n >= self.textures.len() {
                break;
            }
        }
        n.min(self.textures.len())
    }
}

/// The values at a triangle's corner. What the surface doesn't have is None, or left out.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Corner {
    pub position: [f32; 3],
    pub normal: Option<[f32; 3]>,
    /// red, green, blue and alpha, 0 to 1
    pub color: Option<[f32; 4]>,
    pub coords: [Option<[f32; 2]>; 8],
    /// What tells this corner's point, and its first texture coordinates, from others with the
    /// same values: how they move. In an original, their numbers in its arrays.
    pub tags: [usize; 2],
}

#[derive(Debug, Clone, PartialEq)]
pub struct Surface {
    pub look: Look,
    /// wound as the console has them: the front is where the corners run clockwise
    pub triangles: Vec<[Corner; 3]>,
}

// ------------------------------------------------------------- reading --

/// The size of each attribute's index in a vertex.
fn index_sizes(format: u32) -> Result<[usize; ATTRIBUTES]> {
    let mut out = [0; ATTRIBUTES];
    for (i, size) in out.iter_mut().enumerate() {
        *size = match format >> (2 * i) & 3 {
            0 => 0,
            2 => 1,
            3 => 2,
            _ => bail!("a vertex format has values in place of indices"),
        };
    }
    ensure!(
        out[0] == 0 && out[COLOR + 1] == 0,
        "a vertex format has a matrix or a second colour, which no known model has"
    );
    Ok(out)
}

/// The first `N` components of element `i`.
fn values<const N: usize>(a: &Array, i: usize) -> Result<[f32; N]> {
    let at = i * a.stride;
    let b = a.data.get(at..at + a.stride);
    let b = b.with_context(|| format!("a corner has number {i} of {}", a.len()))?;
    let scale = f32::from(1u16 << (a.format & 0xF));
    let mut out = [0.0; N];
    for (c, v) in out.iter_mut().enumerate() {
        *v = match a.format >> 4 {
            0 => f32::from(b[c]) / scale,
            1 => f32::from(b[c] as i8) / scale,
            2 => f32::from(u16::from_be_bytes([b[2 * c], b[2 * c + 1]])) / scale,
            3 => f32::from(i16::from_be_bytes([b[2 * c], b[2 * c + 1]])) / scale,
            _ => f32::from_be_bytes(b[4 * c..4 * c + 4].try_into()?),
        };
    }
    Ok(out)
}

/// The two colour formats that the game's models use: 5, 6 and 5 bits without alpha, and 4 bits
/// each with it.
const RGB565: (u8, u8) = (0x00, 3);
const RGBA4: (u8, u8) = (0x30, 4);

/// Colour `i` of an object's colours, from 0 to 1.
pub fn color(a: &Array, i: usize) -> Result<[f32; 4]> {
    let b = a.data.get(2 * i..2 * i + 2);
    let v = u16::from_be_bytes(b.context("a corner's colour is missing")?.try_into()?);
    let part = |shift: u32, bits: u32| {
        let most = (1u16 << bits) - 1;
        f32::from(v >> shift & most) / f32::from(most)
    };
    Ok(match (a.format, a.width) {
        RGB565 => [part(11, 5), part(5, 6), part(0, 5), 1.0],
        RGBA4 => [part(12, 4), part(8, 4), part(4, 4), part(0, 4)],
        (f, w) => bail!("colours of format {f:#x} with {w} parts, which no known model has"),
    })
}

/// The object's surfaces, in the order they are drawn.
pub fn surfaces(o: &Object) -> Result<Vec<Surface>> {
    let mut bound: [Option<(u16, u32)>; 8] = [None; 8];
    let mut stages = (0, 0, 0);
    let mut sizes = [0; ATTRIBUTES];
    let mut out = Vec::new();
    for s in &o.states {
        match s.id {
            1 => bound[(s.setting >> 13 & 7) as usize] = Some((s.flags, s.setting)),
            2 => sizes = index_sizes(s.setting)?,
            3 => stages = (s.value, s.flags, s.setting),
            n => bail!("display state {n}, which no known model has"),
        }
        let Some(list) = &s.list else { continue };
        // every channel that has coordinates in this format
        let channels = (0..8).filter(|&c| sizes[COORDS + c] != 0).count();
        ensure!(
            (0..channels).all(|c| sizes[COORDS + c] != 0),
            "a vertex format skips a set of texture coordinates"
        );
        let textures = bound[..channels].iter().copied().collect::<Option<_>>();
        let mut look = Look {
            textures: textures.context("a surface has coordinates without a texture")?,
            stages,
            registers: Vec::new(),
        };
        let mut triangles = Vec::new();
        for c in list {
            match c {
                Command::Register(v) => {
                    if !triangles.is_empty() {
                        // the rest of the list is drawn another way
                        out.push(Surface {
                            look: look.clone(),
                            triangles: std::mem::take(&mut triangles),
                        });
                    }
                    look.registers.push(*v);
                }
                Command::Draw { shape, corners, .. } => {
                    let stride: usize = sizes.iter().sum();
                    let corners = corners
                        .chunks_exact(stride)
                        .map(|v| corner(o, &sizes, v))
                        .collect::<Result<Vec<_>>>()?;
                    split(*shape, &corners, &mut triangles);
                }
            }
        }
        if !triangles.is_empty() {
            out.push(Surface { look, triangles });
        }
    }
    Ok(out)
}

fn corner(o: &Object, sizes: &[usize; ATTRIBUTES], vertex: &[u8]) -> Result<Corner> {
    let mut out = Corner::default();
    let mut at = 0;
    for (attribute, &size) in sizes.iter().enumerate() {
        if size == 0 {
            continue;
        }
        let bytes = &vertex[at..at + size];
        at += size;
        let i = bytes.iter().fold(0, |v, &b| v << 8 | usize::from(b));
        match attribute {
            POSITION => {
                out.position = values(&o.positions, i)?;
                out.tags[0] = i;
            }
            NORMAL if o.interleaved => {
                let both: [f32; 6] = values(&o.positions, i)?;
                out.normal = Some([both[3], both[4], both[5]]);
            }
            NORMAL => {
                let normals = o.normals.as_ref();
                out.normal = Some(values(normals.context("a surface wants normals")?, i)?);
            }
            COLOR => {
                let colors = o.colors.as_ref();
                out.color = Some(color(colors.context("a surface wants colours")?, i)?);
            }
            _ => {
                let set = attribute - COORDS;
                let coords = o
                    .coords
                    .get(set)
                    .context("a set of coordinates is missing")?;
                out.coords[set] = Some(values(&coords.array, i)?);
                if set == 0 {
                    out.tags[1] = i;
                }
            }
        }
    }
    Ok(out)
}

/// The triangles of a drawing command.
fn split<T: Copy>(shape: u8, c: &[T], out: &mut Vec<[T; 3]>) {
    match shape {
        0x80 => {
            for q in c.as_chunks::<4>().0 {
                out.extend([[q[0], q[1], q[2]], [q[2], q[3], q[0]]]);
            }
        }
        0x90 => out.extend(c.as_chunks::<3>().0),
        0x98 => out.extend(c.windows(3).enumerate().map(|(i, t)| match i % 2 {
            0 => [t[0], t[1], t[2]],
            _ => [t[2], t[1], t[0]],
        })),
        _ => out.extend((2..c.len()).map(|i| [c[0], c[i - 1], c[i]])),
    }
}

// ------------------------------------------------------------ building --

/// Numbers the different values of an array in the order they come up.
struct Pool<const N: usize> {
    format: u8,
    data: Vec<u8>,
    known: HashMap<([u8; 24], usize), usize>,
    /// each value's tag
    tags: Vec<usize>,
}

impl<const N: usize> Pool<N> {
    fn new(format: u8) -> Self {
        Pool {
            format,
            data: Vec::new(),
            known: HashMap::new(),
            tags: Vec::new(),
        }
    }

    fn put(&mut self, bytes: &[u8], tag: usize) -> usize {
        let mut key = [0; 24];
        key[..bytes.len()].copy_from_slice(bytes);
        let next = self.known.len();
        *self.known.entry((key, tag)).or_insert_with(|| {
            self.data.extend(bytes);
            self.tags.push(tag);
            next
        })
    }

    /// The number of `v` in the pool's format.
    fn add(&mut self, v: [f32; N], tag: usize) -> usize {
        let scale = f32::from(1u16 << (self.format & 0xF));
        let mut bytes = Vec::with_capacity(4 * N);
        for c in v {
            match self.format >> 4 {
                4 => bytes.extend(c.to_be_bytes()),
                // `fitting` has made sure that it fits
                _ => bytes.extend(((c * scale).round() as i16).to_be_bytes()),
            }
        }
        self.put(&bytes, tag)
    }

    fn array(self, width: u8) -> Array {
        let count = self.known.len().max(1);
        Array {
            format: self.format,
            width,
            stride: self.data.len() / count,
            data: self.data,
        }
    }
}

/// `format`, or the finest one with 16-bit numbers that holds numbers up to `most`.
fn fitting(format: u8, most: f32) -> Result<u8> {
    ensure!(most.is_finite(), "a number that isn't finite");
    if format >> 4 == 4 {
        return Ok(format);
    }
    let wanted = if format >> 4 == 3 { format & 0xF } else { 14 };
    for bits in (0..=wanted).rev() {
        if (most * f32::from(1u16 << bits)).round() <= f32::from(i16::MAX) {
            return Ok(0x30 | bits);
        }
    }
    bail!("{most} is too far out: the game's models go up to 32767")
}

fn most(values: impl Iterator<Item = f32>) -> f32 {
    values.fold(
        0.0,
        |m, v| if v.is_nan() { f32::NAN } else { m.max(v.abs()) },
    )
}

/// The object with nothing to draw. It keeps its place in the model, and one point, since the
/// game looks at where an object's points are.
pub fn emptied(like: &Object) -> Object {
    let mut o = like.clone();
    o.states.clear();
    let one = |a: &mut Array| a.data.truncate(a.stride);
    one(&mut o.positions);
    if let Some(a) = &mut o.normals {
        one(a);
    }
    if let Some(a) = &mut o.colors {
        one(a);
    }
    for c in &mut o.coords {
        one(&mut c.array);
    }
    o
}

/// The original's normals. Programs round normals in their own way when they save a model, and each
/// one that is a little off would be stored beside the others that were the same.
struct Normals {
    /// by place: the point for normals that are stored with it, and a cell of space for others
    known: HashMap<[i32; 3], Vec<[f32; 3]>>,
    with_points: bool,
}

impl Normals {
    /// How far off a rounded normal can be. After a trip through Blender each of its three numbers
    /// was off by 0.0015 at most.
    const NEAR: f32 = 0.003;

    fn new(like: &Object) -> Result<Self> {
        let mut out = Normals {
            known: HashMap::new(),
            with_points: like.interleaved,
        };
        if like.interleaved {
            for i in 0..like.positions.len() {
                let v: [f32; 6] = values(&like.positions, i)?;
                out.keep([v[0], v[1], v[2]], [v[3], v[4], v[5]]);
            }
        } else if let Some(normals) = &like.normals {
            for i in 0..normals.len() {
                let n = values(normals, i)?;
                out.keep(n, n);
            }
        }
        Ok(out)
    }

    fn place(&self, at: [f32; 3]) -> [i32; 3] {
        let cell = if self.with_points {
            0.001
        } else {
            2.0 * Self::NEAR
        };
        at.map(|v| (v / cell).round() as i32)
    }

    fn keep(&mut self, at: [f32; 3], normal: [f32; 3]) {
        self.known.entry(self.place(at)).or_default().push(normal);
    }

    /// The nearest of the original's normals if it is almost `n`, or `n`.
    fn nearest(&self, point: [f32; 3], n: [f32; 3]) -> [f32; 3] {
        let place = self.place(if self.with_points { point } else { n });
        let off = |o: &[f32; 3]| (0..3).map(|i| (o[i] - n[i]).powi(2)).sum::<f32>();
        let around = (0..27).map(|i| [i % 3 - 1, i / 3 % 3 - 1, i / 9 - 1]);
        around
            .filter_map(|d| self.known.get(&std::array::from_fn(|i| place[i] + d[i])))
            .flatten()
            .filter(|o| off(o) <= Self::NEAR.powi(2))
            .min_by(|a, b| off(a).total_cmp(&off(b)))
            .copied()
            .unwrap_or(n)
    }
}

/// What to do with the numbers of an object's points, which its skin decides.
type Arrange<'a> = &'a mut dyn FnMut(&Object, &[usize]) -> Result<Vec<Option<usize>>>;

/// What the arrays of a new object belong to: the tag of each point and of each of the first
/// texture coordinates. A gap in the points has none.
#[derive(Debug, Default, PartialEq)]
pub struct Tags {
    pub points: Vec<Option<usize>>,
    pub coords: Vec<usize>,
}

/// The object `like` with other surfaces, drawn in the order given. It keeps its name, its
/// lighting and, where the new values fit, its number formats.
pub fn build(like: &Object, surfaces: &[Surface]) -> Result<Object> {
    Ok(build_tagged(like, surfaces, 0.0, None)?.0)
}

/// `build` for a model that moves. The points get a format for numbers up to `reach` at least.
/// `arrange` is given the object with only its points, and their tags, and returns the number of
/// the point that goes to each place, or None for a gap.
pub fn build_tagged(
    like: &Object,
    surfaces: &[Surface],
    reach: f32,
    arrange: Option<Arrange>,
) -> Result<(Object, Tags)> {
    let corners = || surfaces.iter().flat_map(|s| s.triangles.iter().flatten());
    ensure!(corners().next().is_some(), "there is nothing to draw");
    let lit = like.ambient.is_some();
    let colored = corners().any(|c| c.color.is_some());
    let clear = corners().any(|c| c.color.is_some_and(|c| c[3] < 1.0));

    let mut far = most(corners().flat_map(|c| c.position)).max(reach);
    if like.interleaved {
        // its normals have the same format
        far = far.max(most(corners().flat_map(|c| c.normal.unwrap_or_default())));
        // and its points go farther out in motion, so a larger body needs as much room for that
        let scale = f32::from(1u16 << (like.positions.format & 0xF));
        let was = like
            .positions
            .data
            .chunks(12)
            .flat_map(|p| p.as_chunks::<2>().0.iter().take(3));
        let was = was.fold(0.0, |most: f32, v| {
            most.max(f32::from(i16::from_be_bytes([v[0], v[1]]).unsigned_abs()))
        });
        if was > 0.0 && far > 1.05 * was / scale {
            far *= (f32::from(i16::MAX) / was).min(4.0);
        }
    }
    let mut points = Pool::<3>::new(fitting(like.positions.format, far)?);
    let mut skinned = Pool::<6>::new(points.format);
    let far = most(corners().flat_map(|c| c.normal.unwrap_or_default()));
    let format = like.normals.as_ref().map_or(0x3E, |n| n.format);
    let mut normals = Pool::<3>::new(fitting(format, far)?);
    let old = like.colors.as_ref().map(|c| (c.format, c.width));
    let color_format = match old {
        Some(f) if f == RGBA4 || !clear => f,
        _ if clear => RGBA4,
        _ => RGB565,
    };
    let mut colors = Pool::<4>::new(color_format.0);
    let channels = surfaces.iter().map(|s| s.look.textures.len()).max();
    let mut coords = Vec::new();
    for channel in 0..channels.unwrap_or(0) {
        let far = most(corners().flat_map(|c| c.coords[channel].unwrap_or_default()));
        let format = like.coords.get(channel).map_or(0x3E, |c| c.array.format);
        coords.push(Pool::<2>::new(fitting(format, far)?));
    }

    let known = Normals::new(like)?;
    // each corner as its indices, by attribute
    let mut indexed: Vec<Vec<[[usize; ATTRIBUTES]; 3]>> = Vec::new();
    for s in surfaces {
        let sets = s.look.sets();
        let mut corner = |c: &Corner| -> Result<[usize; ATTRIBUTES]> {
            let mut out = [0; ATTRIBUTES];
            let normal = || {
                let n = c.normal.context("a surface has no normals")?;
                anyhow::Ok(known.nearest(c.position, n))
            };
            if like.interleaved {
                let (p, n) = (c.position, normal()?);
                out[POSITION] = skinned.add([p[0], p[1], p[2], n[0], n[1], n[2]], c.tags[0]);
                out[NORMAL] = out[POSITION];
            } else {
                out[POSITION] = points.add(c.position, c.tags[0]);
                if lit {
                    out[NORMAL] = normals.add(normal()?, 0);
                }
            }
            if colored {
                let c = c.color.unwrap_or([1.0; 4]);
                let part = |v: f32, most: f32| (v.clamp(0.0, 1.0) * most).round() as u16;
                let v = if color_format == RGBA4 {
                    c.iter().fold(0, |all, &v| all << 4 | part(v, 15.0))
                } else {
                    part(c[0], 31.0) << 11 | part(c[1], 63.0) << 5 | part(c[2], 31.0)
                };
                out[COLOR] = colors.put(&v.to_be_bytes(), 0);
            }
            for (channel, pool) in coords.iter_mut().enumerate().take(s.look.textures.len()) {
                let at = match c.coords[channel] {
                    Some(at) if channel < sets => at,
                    None if channel < sets => bail!("a surface has no texture coordinates"),
                    _ => [0.0; 2],
                };
                let tag = if channel == 0 { c.tags[1] } else { 0 };
                out[COORDS + channel] = pool.add(at, tag);
            }
            Ok(out)
        };
        let mut triangles = Vec::with_capacity(s.triangles.len());
        for t in &s.triangles {
            let t = [corner(&t[0])?, corner(&t[1])?, corner(&t[2])?];
            // nothing to see where two corners are the same
            let p = t.map(|c| c[POSITION]);
            if p[0] != p[1] && p[1] != p[2] && p[2] != p[0] {
                triangles.push(t);
            }
        }
        indexed.push(triangles);
    }

    let mut tags = Tags {
        coords: coords.first().map_or(Vec::new(), |c| c.tags.clone()),
        ..Tags::default()
    };
    let (mut positions, point_tags) = if like.interleaved {
        let tags = std::mem::take(&mut skinned.tags);
        (skinned.array(6), tags)
    } else {
        let tags = std::mem::take(&mut points.tags);
        (points.array(3), tags)
    };
    match arrange {
        Some(arrange) => {
            let mut only = emptied(like);
            only.positions = positions.clone();
            let order = arrange(&only, &point_tags)?;
            let mut to = vec![0; point_tags.len()];
            positions.data = vec![0; order.len() * positions.stride];
            let places = positions.data.chunks_exact_mut(positions.stride);
            for ((new, old), place) in order.iter().enumerate().zip(places) {
                if let Some(old) = *old {
                    to[old] = new;
                    place.copy_from_slice(
                        &only.positions.data[old * only.positions.stride..][..place.len()],
                    );
                }
            }
            for c in indexed.iter_mut().flatten().flatten() {
                c[POSITION] = to[c[POSITION]];
                if like.interleaved {
                    c[NORMAL] = c[POSITION];
                }
            }
            tags.points = order.iter().map(|i| Some(point_tags[(*i)?])).collect();
        }
        None => tags.points = point_tags.into_iter().map(Some).collect(),
    }
    let normals = (lit && !like.interleaved).then(|| normals.array(3));
    let colors = match colored {
        true => Some(colors.array(color_format.1)),
        false => like.colors.clone(),
    };
    let coords: Vec<Coords> = coords
        .into_iter()
        .enumerate()
        .map(|(i, pool)| Coords {
            array: pool.array(2),
            name: like
                .coords
                .get(i)
                .or(like.coords.first())
                .map(|c| c.name.clone())
                .unwrap_or_default(),
        })
        .collect();

    let mut bounds = [0.0; 6];
    for axis in 0..3 {
        let on_axis = || corners().map(|c| c.position[axis]);
        bounds[2 * axis] = on_axis().fold(f32::INFINITY, f32::min);
        bounds[2 * axis + 1] = on_axis().fold(f32::NEG_INFINITY, f32::max);
    }

    // the vertex format: indices of one byte where an array is short enough
    let size = |a: Option<&Array>| match a {
        None => 0,
        Some(a) if a.len() <= 256 => 1,
        Some(_) => 2,
    };
    let mut all_sizes = [0; ATTRIBUTES];
    all_sizes[POSITION] = size(Some(&positions));
    all_sizes[NORMAL] = match like.interleaved {
        true => all_sizes[POSITION],
        false => size(normals.as_ref()),
    };
    all_sizes[COLOR] = if colored { size(colors.as_ref()) } else { 0 };
    for (i, c) in coords.iter().enumerate() {
        all_sizes[COORDS + i] = size(Some(&c.array));
    }

    let mut states: Vec<State> = Vec::new();
    let mut bound: [Option<(u16, u32)>; 8] = [None; 8];
    let (mut stages, mut format) = (None, None);
    for (s, triangles) in surfaces.iter().zip(indexed) {
        if triangles.is_empty() {
            continue;
        }
        let state = |id: u8, value: u8, flags: u16, setting: u32| State {
            id,
            value,
            flags,
            setting,
            list: None,
        };
        let before = states.len();
        for (channel, &t) in s.look.textures.iter().enumerate() {
            if bound[channel] != Some(t) {
                bound[channel] = Some(t);
                states.push(state(1, 0, t.0, t.1));
            }
        }
        if stages != Some(s.look.stages) {
            stages = Some(s.look.stages);
            let (value, flags, setting) = s.look.stages;
            states.push(state(3, value, flags, setting));
        }
        let mut sizes = all_sizes;
        for size in &mut sizes[COORDS + s.look.textures.len()..] {
            *size = 0;
        }
        let setting = (0..ATTRIBUTES)
            .filter(|&i| sizes[i] != 0)
            .fold(0, |f, i| f | (sizes[i] as u32 + 1) << (2 * i));
        // a list needs a state to hang from, so one with only other registers repeats the format
        if format != Some(setting) || states.len() == before {
            format = Some(setting);
            states.push(state(2, 0, 0, setting));
        }
        let mut list: Vec<Command> = s
            .look
            .registers
            .iter()
            .map(|&r| Command::Register(r))
            .collect();
        list.extend(draws(&triangles, &sizes));
        if let Some(last) = states.last_mut() {
            last.list = Some(list);
        }
    }
    ensure!(!states.is_empty(), "every triangle is flat");
    let object = Object {
        name: like.name.clone(),
        bounds,
        corners: Vec::new(),
        positions,
        interleaved: like.interleaved,
        colors,
        coords,
        normals,
        ambient: like.ambient,
        states,
    };
    Ok((object, tags))
}

/// The drawing commands for `triangles`: strips, then what is left over as single triangles.
fn draws(triangles: &[[[usize; ATTRIBUTES]; 3]], sizes: &[usize; ATTRIBUTES]) -> Vec<Command> {
    let mut known = HashMap::new();
    let mut vertices = Vec::new();
    let mut number = |c: &[usize; ATTRIBUTES]| {
        *known.entry(*c).or_insert_with(|| {
            vertices.push(*c);
            vertices.len() - 1
        })
    };
    let numbered: Vec<[usize; 3]> = triangles
        .iter()
        .map(|t| [number(&t[0]), number(&t[1]), number(&t[2])])
        .collect();
    let command = |shape: u8, run: &[usize]| {
        let mut corners = Vec::new();
        for &v in run {
            for (&i, &size) in vertices[v].iter().zip(sizes) {
                corners.extend(&(i as u16).to_be_bytes()[2 - size..]);
            }
        }
        Command::Draw {
            shape,
            corners,
            count: run.len() as u16,
        }
    };
    let (strips, single) = strips(&numbered);
    let mut out: Vec<Command> = strips.iter().map(|s| command(0x98, s)).collect();
    let single = single.as_flattened();
    out.extend(single.chunks(0xFFFF).map(|run| command(0x90, run)));
    out
}

/// Joins triangles that share a side into strips, and returns those that are alone.
pub(crate) fn strips(triangles: &[[usize; 3]]) -> (Vec<Vec<usize>>, Vec<[usize; 3]>) {
    // the triangles on each side, by the direction they go along it
    let mut sides: HashMap<(usize, usize), Vec<usize>> = HashMap::new();
    for (i, t) in triangles.iter().enumerate() {
        for k in 0..3 {
            sides.entry((t[k], t[(k + 1) % 3])).or_default().push(i);
        }
    }
    let mut used = vec![false; triangles.len()];
    // the triangle that carries on a strip that ends in `p` and `q`, and its new corner. Every
    // second triangle of a strip has its corners the other way round.
    let next = |used: &[bool], taken: &[usize], n: usize, p: usize, q: usize| {
        let side = if n.is_multiple_of(2) { (p, q) } else { (q, p) };
        let on_side = sides.get(&side)?;
        let i = *on_side.iter().find(|&&i| !used[i] && !taken.contains(&i))?;
        let k = (0..3).find(|&k| (triangles[i][k], triangles[i][(k + 1) % 3]) == side)?;
        Some((i, triangles[i][(k + 2) % 3]))
    };
    let mut out = Vec::new();
    let mut single = Vec::new();
    for start in 0..triangles.len() {
        if used[start] {
            continue;
        }
        let mut best: (Vec<usize>, Vec<usize>) = (Vec::new(), Vec::new());
        for turn in 0..3 {
            let t = triangles[start];
            let mut strip = vec![t[turn], t[(turn + 1) % 3], t[(turn + 2) % 3]];
            let mut taken = vec![start];
            while strip.len() < LONGEST_STRIP {
                let end = [strip[strip.len() - 2], strip[strip.len() - 1]];
                let Some((i, corner)) = next(&used, &taken, taken.len(), end[0], end[1]) else {
                    break;
                };
                taken.push(i);
                strip.push(corner);
            }
            if taken.len() > best.1.len() {
                best = (strip, taken);
            }
        }
        for &i in &best.1 {
            used[i] = true;
        }
        match best.1.len() {
            1 => single.push(triangles[start]),
            _ => out.push(best.0),
        }
    }
    (out, single)
}

/// Longer strips save next to nothing.
const LONGEST_STRIP: usize = 256;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_draw_the_same_triangles() {
        // a grid of quads, a triangle alone, and one that turns the other way
        let mut all: Vec<[usize; 3]> = Vec::new();
        for y in 0..5 {
            for x in 0..7 {
                let a = y * 8 + x;
                all.extend([[a, a + 8, a + 1], [a + 1, a + 8, a + 9]]);
            }
        }
        all.extend([[100, 101, 102], [1, 0, 8]]);
        let (long, single) = strips(&all);
        assert!(long.len() < 12, "{} strips", long.len());
        let mut got = single;
        for s in &long {
            split(0x98, s, &mut got);
        }
        let turned = |mut all: Vec<[usize; 3]>| {
            for t in &mut all {
                let first = (0..3).min_by_key(|&i| t[i]).unwrap();
                t.rotate_left(first);
            }
            all.sort_unstable();
            all
        };
        assert_eq!(turned(got), turned(all));
    }

    #[test]
    fn rounded_normals_are_the_original_ones() {
        let mut known = Normals {
            known: HashMap::new(),
            with_points: false,
        };
        known.keep([0.0, 0.6, 0.8], [0.0, 0.6, 0.8]);
        known.keep([0.001, 0.6, 0.8], [0.001, 0.6, 0.8]);
        let near = |n| known.nearest([5.0; 3], n);
        assert_eq!(near([0.0, 0.6, 0.8]), [0.0, 0.6, 0.8]);
        assert_eq!(near([0.0009, 0.6011, 0.7992]), [0.001, 0.6, 0.8]);
        assert_eq!(near([0.0, 0.61, 0.79]), [0.0, 0.61, 0.79]);
    }

    #[test]
    fn formats_hold_what_they_have_to() {
        assert_eq!(fitting(0x3A, 31.9).unwrap(), 0x3A);
        assert_eq!(fitting(0x3A, 33.0).unwrap(), 0x39);
        assert_eq!(fitting(0x3E, 32767.0).unwrap(), 0x30);
        assert!(fitting(0x3A, 40000.0).is_err());
        assert_eq!(fitting(0x40, 40000.0).unwrap(), 0x40);
        assert!(fitting(0x3A, f32::NAN).is_err());
    }
}
