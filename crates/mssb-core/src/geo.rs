//! A model as the game stores it, for reading, changing and writing back.
//!
//! `c3.rs` reads a GeoPalette into triangles for viewing and export, and drops what those don't
//! need. This keeps everything the game reads (the layout is described there), so that a model
//! can be written: every array with its number format, every display state, and the console
//! commands of every display list.
//!
//! [`Palette::write`] lays the parts out the way Nintendo's converter did. Rewriting an original
//! gives the same bytes, except in the few models where the converter pointed a texture's name
//! into a display list. The game never reads those names.

use std::fmt;

use anyhow::{bail, ensure, Context, Result};

use crate::c3::{cstr, vertex_layout, GEOPALETTE_VERSION};

/// The size of `DODisplayLayout`, which starts each object.
const LAYOUT: usize = 0x34;
/// The baseball models have a longer one, with the corners of their bounding box behind it.
const LONG_LAYOUT: usize = 0x88;
/// Display lists, and arrays the console's skinning works on, start on a cache line.
const LINE: usize = 32;

/// The command that sets one of the console's drawing registers (culling, depth, blending).
const SET_REGISTER: u8 = 0x61;

#[derive(Debug, Clone, PartialEq)]
pub struct Palette {
    /// `GEOPALETTE_VERSION`, or 0 in two stadium files
    pub version: u32,
    pub objects: Vec<Object>,
}

/// A name as the file has it, without its end. Some are Japanese, in Shift JIS.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Name(pub Vec<u8>);

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&cstr(&self.0, 0))
    }
}

impl fmt::Debug for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.to_string())
    }
}

/// One mesh, with a position in the skeleton of its own.
#[derive(Debug, Clone, PartialEq)]
pub struct Object {
    pub name: Name,
    /// min x, max x, min y, max y, min z, max z
    pub bounds: [f32; 6],
    /// what the longer layout of the baseball models has behind the bounds
    pub corners: Vec<f32>,
    pub positions: Array,
    /// Each position is followed by its normal, as the skinning wants it. `normals` is None then.
    pub interleaved: bool,
    pub colors: Option<Array>,
    pub coords: Vec<Coords>,
    pub normals: Option<Array>,
    /// how much of the ambient light the object takes, in percent. None without lighting.
    pub ambient: Option<f32>,
    pub states: Vec<State>,
}

/// An array of points, normals, colours or texture coordinates, in the console's number format.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Array {
    /// The component type in the high four bits, the number of fraction bits in the low four.
    pub format: u8,
    /// components per element
    pub width: u8,
    /// bytes per element
    pub stride: usize,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Coords {
    pub array: Array,
    /// the texture file's name on the artists' side
    pub name: Name,
}

/// One entry of a display state list: sets a texture (id 1), the vertex format (2) or the texture
/// stages (3), then draws its list if it has one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct State {
    pub id: u8,
    pub value: u8,
    pub flags: u16,
    pub setting: u32,
    pub list: Option<Vec<Command>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Sets a drawing register of the console: its number in the top byte, then its value.
    Register(u32),
    Draw {
        /// 0x80 quads, 0x90 triangles, 0x98 a strip, 0xA0 a fan
        shape: u8,
        /// the packed indices, laid out as the last vertex format (state 2) says
        corners: Vec<u8>,
        count: u16,
    },
}

impl Array {
    /// The bytes of one component of a point or texture coordinate.
    fn component(format: u8) -> Result<usize> {
        Ok(match format >> 4 {
            0 | 1 => 1,
            2 | 3 => 2,
            4 => 4,
            n => bail!("component type {n} is not one of the console's"),
        })
    }

    fn color(format: u8) -> Result<usize> {
        Ok(match format >> 4 {
            0 | 3 => 2,
            1 | 4 => 3,
            2 | 5 => 4,
            n => bail!("colour type {n} is not one of the console's"),
        })
    }

    pub fn len(&self) -> usize {
        self.data.len() / self.stride
    }

    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }
}

// ------------------------------------------------------------- reading --

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn bytes(&self, at: usize, n: usize) -> Result<&[u8]> {
        at.checked_add(n)
            .and_then(|end| self.0.get(at..end))
            .with_context(|| format!("{n} bytes at {at:#x} are past the end of the model"))
    }

    fn u8(&self, at: usize) -> Result<u8> {
        Ok(self.bytes(at, 1)?[0])
    }

    fn u16(&self, at: usize) -> Result<u16> {
        Ok(u16::from_be_bytes(self.bytes(at, 2)?.try_into()?))
    }

    fn u32(&self, at: usize) -> Result<u32> {
        Ok(u32::from_be_bytes(self.bytes(at, 4)?.try_into()?))
    }

    fn ptr(&self, at: usize) -> Result<usize> {
        Ok(self.u32(at)? as usize)
    }

    fn f32(&self, at: usize) -> Result<f32> {
        Ok(f32::from_bits(self.u32(at)?))
    }

    fn name(&self, at: usize) -> Result<Name> {
        let rest = self.0.get(at..).context("a name is past the end")?;
        let end = rest.iter().position(|&b| b == 0);
        Ok(Name(rest[..end.context("a name has no end")?].to_vec()))
    }

    /// The array that the record at `rec` describes, in the object at `base`.
    fn array(&self, base: usize, rec: usize, color: bool) -> Result<Array> {
        let at = base + self.ptr(rec)?;
        let count = usize::from(self.u16(rec + 4)?);
        let (format, width) = (self.u8(rec + 6)?, self.u8(rec + 7)?);
        let stride = if color {
            Array::color(format)?
        } else {
            Array::component(format)? * usize::from(width)
        };
        ensure!(stride > 0, "an array has no components");
        Ok(Array {
            format,
            width,
            stride,
            data: self.bytes(at, count * stride)?.to_vec(),
        })
    }

    fn list(&self, at: usize, len: usize, stride: usize) -> Result<Vec<Command>> {
        let (mut p, end) = (at, at + len);
        let mut out = Vec::new();
        while p < end {
            let op = self.u8(p)?;
            if op == 0 {
                // the rest of the last cache line
                let rest = self.bytes(p, end - p)?;
                ensure!(
                    rest.len() < LINE && rest.iter().all(|&b| b == 0),
                    "a display list goes on after a gap"
                );
                break;
            }
            if op == SET_REGISTER {
                out.push(Command::Register(self.u32(p + 1)?));
                p += 5;
                continue;
            }
            ensure!(
                matches!(op, 0x80 | 0x90 | 0x98 | 0xA0),
                "unknown command {op:#x} in a display list"
            );
            ensure!(stride > 0, "a display list has no vertex format");
            let count = self.u16(p + 1)?;
            let n = usize::from(count) * stride;
            out.push(Command::Draw {
                shape: op,
                corners: self.bytes(p + 3, n)?.to_vec(),
                count,
            });
            p += 3 + n;
        }
        ensure!(p <= end, "a display list runs past its end");
        Ok(out)
    }

    fn object(&self, base: usize, name: Name) -> Result<Object> {
        let at = |field: usize| self.ptr(base + field);
        let (ppos, pcol, ptex) = (at(0)?, at(4)?, at(8)?);
        let (plight, pdisp) = (at(0xC)?, at(0x10)?);
        ensure!(
            self.u32(base + 0x14)? & 0x00FF_FFFF == 0x00FF_0000 && at(0x18)? == 0,
            "the object {name} has settings that no known model has"
        );
        ensure!(
            matches!(ppos, LAYOUT | LONG_LAYOUT),
            "the object {name} starts with a layout of {ppos:#x} bytes"
        );
        let mut bounds = [0.0; 6];
        for (i, b) in bounds.iter_mut().enumerate() {
            *b = self.f32(base + 0x1C + 4 * i)?;
        }
        let corners = (LAYOUT..ppos)
            .step_by(4)
            .map(|o| self.f32(base + o))
            .collect::<Result<_>>()?;

        let positions = self.array(base, base + ppos, false)?;
        let interleaved = positions.width == 6;
        ensure!(
            interleaved || positions.width == 3,
            "the points of {name} have {} components",
            positions.width
        );
        let colors = match pcol {
            0 => None,
            p => Some(self.array(base, base + p, true)?),
        };

        ensure!(pdisp != 0, "the object {name} draws nothing");
        let disp = base + pdisp;
        let first = base + self.ptr(disp + 4)?;
        let mut stride = 0;
        let mut states = Vec::new();
        let mut lists = Vec::new();
        for i in 0..usize::from(self.u16(disp + 8)?) {
            let rec = first + 16 * i;
            let (id, setting) = (self.u8(rec)?, self.u32(rec + 4)?);
            if id == 2 {
                stride = vertex_layout(setting).stride;
            }
            let (plist, len) = (self.ptr(rec + 8)?, self.ptr(rec + 12)?);
            let list = match plist {
                0 => None,
                p => {
                    lists.push(p..p + len);
                    Some(self.list(base + p, len, stride)?)
                }
            };
            states.push(State {
                id,
                value: self.u8(rec + 1)?,
                flags: self.u16(rec + 2)?,
                setting,
                list,
            });
        }

        let mut coords = Vec::new();
        for t in 0..usize::from(self.u8(base + 0x14)?) {
            let rec = base + ptex + 16 * t;
            let mut pname = self.ptr(rec + 8)?;
            // where the converter pointed into the display lists, the name is behind them
            if lists.iter().any(|l| l.contains(&pname)) {
                pname = lists.iter().map(|l| l.end).max().unwrap_or(pname);
            }
            coords.push(Coords {
                array: self.array(base, rec, false)?,
                name: self.name(base + pname)?,
            });
        }

        let (mut normals, mut ambient) = (None, None);
        if plight != 0 {
            let array = self.array(base, base + plight, false)?;
            ambient = Some(self.f32(base + plight + 8)?);
            if interleaved {
                let half = positions.stride / 2;
                ensure!(
                    self.ptr(base + plight)? == self.ptr(base + ppos)? + half
                        && (array.format, array.width, array.len())
                            == (positions.format, 6, positions.len()),
                    "the normals of {name} are not next to its points"
                );
            } else {
                normals = Some(array);
            }
        }
        ensure!(
            !interleaved || ambient.is_some(),
            "the object {name} has normals but no lighting"
        );
        Ok(Object {
            name,
            bounds,
            corners,
            positions,
            interleaved,
            colors,
            coords,
            normals,
            ambient,
            states,
        })
    }
}

impl Palette {
    /// The model in `section`, a file section of kind `geopalette`.
    pub fn read(section: &[u8]) -> Result<Palette> {
        let r = Reader(section);
        let version = r.u32(0)?;
        ensure!(
            version == GEOPALETTE_VERSION || version == 0,
            "this is not a model"
        );
        ensure!(
            r.u32(4)? == 0 && r.u32(8)? == 0,
            "the model has user data, which no known model has"
        );
        let (count, first) = (r.ptr(0xC)?, r.ptr(0x10)?);
        ensure!(count > 0 && count <= 512, "a model with {count} objects");
        let mut objects = Vec::with_capacity(count);
        for i in 0..count {
            let rec = first + 8 * i;
            let name = r.name(r.ptr(rec + 4)?)?;
            objects.push(r.object(r.ptr(rec)?, name)?);
        }
        Ok(Palette { version, objects })
    }

    // --------------------------------------------------------- writing --

    /// The model as a file section.
    pub fn write(&self) -> Result<Vec<u8>> {
        let mut w = Writer::default();
        w.u32(self.version);
        w.u32(0);
        w.u32(0);
        w.u32(self.objects.len() as u32);
        w.u32(0x14);
        for _ in &self.objects {
            w.u32(0);
            w.u32(0);
        }
        for (i, o) in self.objects.iter().enumerate() {
            w.align(4);
            let at = w.0.len();
            w.set(0x14 + 8 * i, at);
            w.object(o)
                .with_context(|| format!("the object {}", o.name))?;
        }
        for (i, o) in self.objects.iter().enumerate() {
            let at = w.0.len();
            w.set(0x14 + 8 * i + 4, at);
            w.name(&o.name)?;
        }
        w.align(LINE);
        Ok(w.0)
    }
}

#[derive(Default)]
struct Writer(Vec<u8>);

impl Writer {
    fn u16(&mut self, v: u16) {
        self.0.extend(v.to_be_bytes());
    }

    fn u32(&mut self, v: u32) {
        self.0.extend(v.to_be_bytes());
    }

    fn set(&mut self, at: usize, v: usize) {
        self.0[at..at + 4].copy_from_slice(&(v as u32).to_be_bytes());
    }

    fn align(&mut self, n: usize) {
        self.0.resize(self.0.len().next_multiple_of(n), 0);
    }

    fn name(&mut self, n: &Name) -> Result<()> {
        ensure!(!n.0.contains(&0), "the name {n} has a zero byte in it");
        self.0.extend(&n.0);
        self.0.push(0);
        Ok(())
    }

    /// The record of an array, up to its number of components. The place of the data comes later.
    fn record(&mut self, a: &Array) -> Result<usize> {
        let count = u16::try_from(a.len());
        let at = self.0.len();
        self.u32(0);
        self.u16(count.context("more than 65535 points, normals or coordinates")?);
        self.0.extend([a.format, a.width]);
        Ok(at)
    }

    fn data(&mut self, base: usize, rec: usize, a: &Array) {
        let at = self.0.len() - base;
        self.set(rec, at);
        self.0.extend(&a.data);
        self.align(4);
    }

    fn object(&mut self, o: &Object) -> Result<()> {
        let base = self.0.len();
        let here = |w: &Writer| w.0.len() - base;
        for _ in 0..5 {
            self.u32(0);
        }
        ensure!(o.coords.len() <= 8, "more than 8 sets of coordinates");
        self.0.extend([o.coords.len() as u8, 0xFF, 0, 0]);
        self.u32(0);
        for v in o.bounds.iter().chain(&o.corners) {
            self.u32(v.to_bits());
        }

        let at = here(self);
        self.set(base, at);
        let points = self.record(&o.positions)?;
        if o.interleaved {
            self.align(LINE);
        }
        let first_point = here(self);
        self.data(base, points, &o.positions);
        if o.interleaved {
            self.align(LINE);
        }

        if let Some(c) = &o.colors {
            let at = here(self);
            self.set(base + 4, at);
            let rec = self.record(c)?;
            self.data(base, rec, c);
        }

        let mut coord_recs = Vec::new();
        if !o.coords.is_empty() {
            let at = here(self);
            self.set(base + 8, at);
            for c in &o.coords {
                coord_recs.push(self.record(&c.array)?);
                self.u32(0);
                self.u32(0);
            }
            for (c, &rec) in o.coords.iter().zip(&coord_recs) {
                self.data(base, rec, &c.array);
            }
        }

        if let Some(ambient) = o.ambient {
            let at = here(self);
            self.set(base + 0xC, at);
            let array = if o.interleaved {
                &o.positions
            } else {
                o.normals.as_ref().context("lighting without normals")?
            };
            let rec = self.record(array)?;
            self.u32(ambient.to_bits());
            if o.interleaved {
                self.set(rec, first_point + o.positions.stride / 2);
            } else {
                self.data(base, rec, array);
            }
        }

        let at = here(self);
        self.set(base + 0x10, at);
        let bank = self.0.len();
        self.u32(0);
        self.u32(at as u32 + 12);
        self.u16(u16::try_from(o.states.len()).context("more than 65535 display states")?);
        self.u16(0);
        let first = self.0.len();
        for s in &o.states {
            self.0.extend([s.id, s.value]);
            self.u16(s.flags);
            self.u32(s.setting);
            self.u32(0);
            self.u32(0);
        }
        self.align(LINE);
        let at = here(self);
        self.set(bank, at);
        for (i, s) in o.states.iter().enumerate() {
            let Some(list) = &s.list else { continue };
            let start = self.0.len();
            for c in list {
                match c {
                    Command::Register(v) => {
                        self.0.push(SET_REGISTER);
                        self.u32(*v);
                    }
                    Command::Draw {
                        shape,
                        corners,
                        count,
                    } => {
                        self.0.push(*shape);
                        self.u16(*count);
                        self.0.extend(corners);
                    }
                }
            }
            self.align(LINE);
            self.set(first + 16 * i + 8, start - base);
            let len = self.0.len() - start;
            self.set(first + 16 * i + 12, len);
        }

        // sets that share a texture share its name
        let mut names: Vec<(&Name, usize)> = Vec::new();
        for (c, &rec) in o.coords.iter().zip(&coord_recs) {
            let known = names.iter().find(|n| *n.0 == c.name);
            let at = match known {
                Some(n) => n.1,
                None => {
                    let at = here(self);
                    self.name(&c.name)?;
                    names.push((&c.name, at));
                    at
                }
            };
            self.set(rec + 8, at);
        }
        self.align(4);
        Ok(())
    }
}
