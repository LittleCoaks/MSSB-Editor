//! The shapes a model changes between: a character's expressions, and the poses of its hands.
//!
//! While a model moves, the game writes over parts of its arrays with one of several stored
//! versions, or with a mix of two (`applyMorphTrack` in the decomp). This file has those
//! versions: the points of a mouth and eyelids, and the texture coordinates of the eyes, which
//! look elsewhere that way. The tracks that choose one are in other files, and name them by
//! number.
//!
//! ```text
//! 0x00 u16 4, u16 groups, u16 targets, u16 0, u32 groups at, u32 targets at, u32 0
//! target (0x10): u16 number, u8 kind, u8 components and their size, u32 0, u32 0, u32 spare
//! group (0x0C): u16 shapes, u16 records, u32 size of a record, u32 records at
//! record: u32 count, u8 number, u8 kind and flag, u8 components, u8 their size, u32 runs at,
//!         u32 values at[shapes]
//! run: u16 first, u16 count (0 ends the list)
//! ```
//!
//! A character's body is bent by its skeleton (see `skin.rs`), so there the points at rest in
//! the skin are what changes, and those of each added list on their own. `spare` is room for a
//! second copy of the array, which only the game's demos used, so it is not kept.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{bail, ensure, Context, Result};

use crate::geo::{Array, Palette};

const HEADER: usize = 0x14;
const TARGET: usize = 0x10;
const GROUP: usize = 0xC;

/// The array that changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Target {
    /// The points of an object, by its number. With their normals when a skeleton bends it.
    Points(u16),
    /// The points of one of the skin's added lists, by its number.
    Added(u16),
    /// The first set of texture coordinates of an object.
    Coords(u16),
    /// An object's normals (kind 2), its colours (3) or a further set of its texture coordinates
    /// (5 and up). A few props have these.
    Other(u16, u8),
}

/// The kind that colours have: two numbers of a byte.
const COLORS: u8 = 3;

impl Target {
    fn code(self) -> (u16, u8) {
        match self {
            Target::Points(n) => (n, 1),
            Target::Added(n) => (n, 0),
            Target::Coords(n) => (n, 4),
            Target::Other(n, kind) => (n, kind),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Moved {
    pub target: Target,
    /// numbers per element, with a colour as one number
    pub width: usize,
    /// Goes from shape to shape at once, with no mix in between.
    pub sudden: bool,
    /// By element: its values in each shape, one after the other.
    pub values: BTreeMap<u16, Vec<i16>>,
}

impl Moved {
    /// An element's values in a shape.
    pub fn at(&self, element: usize, shape: usize) -> Option<&[i16]> {
        let all = self.values.get(&u16::try_from(element).ok()?)?;
        all.get(shape * self.width..(shape + 1) * self.width)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Morph {
    pub shapes: usize,
    pub moved: Vec<Moved>,
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn bytes(&self, at: usize, n: usize) -> Result<&[u8]> {
        at.checked_add(n)
            .and_then(|end| self.0.get(at..end))
            .with_context(|| format!("{n} bytes at {at:#x} are past the end of the shapes"))
    }

    fn u16(&self, at: usize) -> Result<u16> {
        Ok(u16::from_be_bytes(self.bytes(at, 2)?.try_into()?))
    }

    fn u32(&self, at: usize) -> Result<usize> {
        Ok(u32::from_be_bytes(self.bytes(at, 4)?.try_into()?) as usize)
    }
}

/// Whether a file's section has shapes.
pub fn is_morph(data: &[u8], base: usize) -> bool {
    let Some(h) = data.get(base..).and_then(|d| d.first_chunk::<HEADER>()) else {
        return false;
    };
    let count = |at: usize| usize::from(u16::from_be_bytes([h[at], h[at + 1]]));
    let groups_at = HEADER + TARGET * count(4);
    h[..2] == [0, 4]
        && (1..=8).contains(&count(2))
        && (1..=64).contains(&count(4))
        && h[6..8] == [0, 0]
        && h[8..12] == (groups_at as u32).to_be_bytes()
        && h[12..16] == (HEADER as u32).to_be_bytes()
}

/// How many numbers an element has, and their size.
fn parts(m: &Moved) -> (u8, u8) {
    match m.target {
        Target::Other(_, COLORS) => (2, 1),
        _ => (m.width as u8, 2),
    }
}

/// Whether shapes can be of a model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fit {
    No,
    /// it has points for them all
    Maybe,
    /// one of the shapes is the model as it is
    Same,
}

impl Morph {
    /// Whether a glTF file shows its shapes, as shape keys. Those of texture coordinates stay out.
    pub fn moves_points(&self) -> bool {
        self.moved
            .iter()
            .any(|m| matches!(m.target, Target::Points(_)))
    }

    /// Whether these can be the shapes of `model`.
    pub fn fit(&self, model: &Palette) -> Fit {
        let mut same = vec![0; self.shapes];
        let mut all = 0;
        for m in &self.moved {
            let array = match m.target {
                Target::Points(n) => model.objects.get(usize::from(n)).map(|o| &o.positions),
                Target::Coords(n) => {
                    let o = model.objects.get(usize::from(n));
                    o.and_then(|o| o.coords.first()).map(|c| &c.array)
                }
                Target::Other(n, kind) => {
                    model.objects.get(usize::from(n)).and_then(|o| match kind {
                        2 => o.normals.as_ref(),
                        COLORS => o.colors.as_ref(),
                        _ => o.coords.get(usize::from(kind - 4)).map(|c| &c.array),
                    })
                }
                Target::Added(_) => continue,
            };
            let fits = |a: &&Array| {
                a.stride == 2 * m.width && m.values.keys().all(|&i| usize::from(i) < a.len())
            };
            let Some(array) = array.filter(fits) else {
                return Fit::No;
            };
            for &i in m.values.keys() {
                all += 1;
                let at = usize::from(i) * array.stride;
                let rest = array.data[at..at + array.stride].as_chunks::<2>().0;
                for (shape, same) in same.iter_mut().enumerate() {
                    let v = m.at(i.into(), shape).unwrap_or_default().iter();
                    *same += usize::from(v.map(|v| v.to_be_bytes()).eq(rest.iter().copied()));
                }
            }
        }
        match same.iter().max() {
            Some(&n) if n * 10 >= all * 9 => Fit::Same,
            _ => Fit::Maybe,
        }
    }

    pub fn read(section: &[u8]) -> Result<Morph> {
        ensure!(is_morph(section, 0), "this file has no shapes");
        let r = Reader(section);
        let mut out = Morph::default();
        for i in 0..usize::from(r.u16(4)?) {
            // the highest bit would choose the second copy
            let kind = r.bytes(HEADER + TARGET * i + 2, 1)?[0];
            ensure!(kind & 0x80 == 0, "shapes in the way of the game's demos");
        }
        for g in 0..usize::from(r.u16(2)?) {
            let group = r.u32(8)? + GROUP * g;
            let shapes = usize::from(r.u16(group)?);
            ensure!(
                g == 0 || shapes == out.shapes,
                "parts of the model have different numbers of shapes"
            );
            out.shapes = shapes;
            for i in 0..usize::from(r.u16(group + 2)?) {
                let rec = r.u32(group + 8)? + r.u32(group + 4)? * i;
                let [number, kind, width, size] = *r.bytes(rec + 4, 4)? else {
                    bail!("a record is cut short");
                };
                let number = u16::from(number);
                let target = match (kind & 0x7F, width, size) {
                    (0, 6, 2) => Target::Added(number),
                    (1, 3 | 6, 2) => Target::Points(number),
                    (4, 2, 2) => Target::Coords(number),
                    (k @ 2, 3, 2) | (k @ COLORS, 2, 1) | (k @ 5..=11, 2, 2) => {
                        Target::Other(number, k)
                    }
                    _ => bail!("shapes of a kind that no known model has"),
                };
                let width = width * size / 2;
                let mut moved = Moved {
                    target,
                    width: width.into(),
                    sudden: kind & 0x80 != 0,
                    values: BTreeMap::new(),
                };
                let mut elements = Vec::new();
                let mut run = r.u32(rec + 8)?;
                loop {
                    let (first, count) = (r.u16(run)?, r.u16(run + 2)?);
                    if count == 0 {
                        break;
                    }
                    let end = first.checked_add(count).context("a run is too long")?;
                    elements.extend(first..end);
                    run += 4;
                }
                for shape in 0..shapes {
                    let at = r.u32(rec + 12 + 4 * shape)?;
                    let bytes = 2 * moved.width;
                    let all = r.bytes(at, bytes * elements.len())?;
                    for (&e, v) in elements.iter().zip(all.chunks_exact(bytes)) {
                        let v = v.as_chunks::<2>().0;
                        let all = moved.values.entry(e).or_default();
                        all.extend(v.iter().map(|b| i16::from_be_bytes(*b)));
                    }
                }
                out.moved.push(moved);
            }
        }
        Ok(out)
    }

    pub fn write(&self) -> Result<Vec<u8>> {
        // the game looks for each record's target from the last one's on
        let coords = |m: &&Moved| matches!(m.target, Target::Coords(_));
        let (second, first): (Vec<&Moved>, Vec<&Moved>) = self
            .moved
            .iter()
            .filter(|m| !m.values.is_empty())
            .partition(coords);
        let groups: Vec<Vec<&Moved>> = [first, second]
            .into_iter()
            .filter(|g| !g.is_empty())
            .collect();
        let targets: BTreeSet<Target> = groups.iter().flatten().map(|m| m.target).collect();
        let count: usize = groups.iter().map(Vec::len).sum();
        ensure!(count > 0, "there is nothing that changes");
        ensure!(targets.len() == count, "two sets of shapes for one array");

        let mut out = Vec::new();
        let short = |out: &mut Vec<u8>, v: usize| -> Result<()> {
            out.extend(u16::try_from(v)?.to_be_bytes());
            Ok(())
        };
        let long = |out: &mut Vec<u8>, v: usize| out.extend((v as u32).to_be_bytes());
        let set = |out: &mut [u8], at: usize, v: usize| {
            out[at..at + 4].copy_from_slice(&(v as u32).to_be_bytes());
        };
        for v in [4, groups.len(), count, 0] {
            short(&mut out, v)?;
        }
        for v in [HEADER + TARGET * count, HEADER, 0] {
            long(&mut out, v);
        }
        for m in groups.iter().flatten() {
            let (number, kind) = m.target.code();
            short(&mut out, number.into())?;
            let (count, size) = parts(m);
            out.extend([kind, count << 4 | size]);
            (0..3).for_each(|_| long(&mut out, 0));
        }
        let size = 12 + 4 * self.shapes;
        let mut at = out.len() + GROUP * groups.len();
        for g in &groups {
            short(&mut out, self.shapes)?;
            short(&mut out, g.len())?;
            long(&mut out, size);
            long(&mut out, at);
            at += size * g.len();
        }
        let mut rec = out.len();
        out.resize(at, 0);
        for m in groups.into_iter().flatten() {
            let (number, kind) = m.target.code();
            set(&mut out, rec, m.values.len());
            out[rec + 4] = u8::try_from(number).context("the model has too many parts")?;
            out[rec + 5] = kind | if m.sudden { 0x80 } else { 0 };
            (out[rec + 6], out[rec + 7]) = parts(m);
            let runs = out.len();
            set(&mut out, rec + 8, runs);
            let elements: Vec<u16> = m.values.keys().copied().collect();
            for run in elements.chunk_by(|a, b| a + 1 == *b) {
                short(&mut out, run[0].into())?;
                short(&mut out, run.len())?;
            }
            long(&mut out, 0);
            for shape in 0..self.shapes {
                let at = out.len();
                set(&mut out, rec + 12 + 4 * shape, at);
                for v in m.values.values() {
                    let v = v.get(shape * m.width..(shape + 1) * m.width);
                    let v = v.context("a point has too few shapes")?;
                    out.extend(v.iter().flat_map(|v| v.to_be_bytes()));
                }
            }
            rec += size;
        }
        out.resize(out.len().next_multiple_of(32), 0);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shapes_are_read_as_they_were_written() {
        let moved = |target, width: usize, sudden, elements: &[u16]| Moved {
            target,
            width,
            sudden,
            values: elements
                .iter()
                .map(|&e| (e, (0..3 * width as i16).map(|v| v - e as i16).collect()))
                .collect(),
        };
        let m = Morph {
            shapes: 3,
            moved: vec![
                moved(Target::Points(1), 6, false, &[4, 5, 6, 9]),
                moved(Target::Added(0), 6, false, &[0]),
                moved(Target::Coords(1), 2, true, &[7, 300]),
            ],
        };
        let file = m.write().unwrap();
        assert!(is_morph(&file, 0));
        assert!(!crate::skin::is_skin(&file, 0));
        assert_eq!(Morph::read(&file).unwrap(), m);
        assert_eq!(m.moved[2].at(300, 1).unwrap(), [2 - 300, 3 - 300]);
        assert!(Morph::read(&file[..file.len() - 40]).is_err());
        assert!(Morph::default().write().is_err());
    }
}
