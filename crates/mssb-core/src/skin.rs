//! The skin of a character: which bones move each point of its body, and how much.
//!
//! The processor bends the body before each frame is drawn (`SKNItS16` in the decomp). It takes
//! the points at rest from this file, and writes the bent ones over the model's own. For speed
//! it goes through three kinds of lists:
//!
//! - points that move with one bone,
//! - points between two bones, with a weight for each,
//! - one more bone's part in points that other lists have already written.
//!
//! The first two kinds are copied in whole cache lines, so no two of their runs may share one.
//! That decides where each point is in the model, and leaves gaps between the runs. The points
//! at rest are laid out just like the model's.
//!
//! ```text
//! 0x00 u16 single lists, u16 double lists, u16 added lists, u8 fraction bits, u8 number format
//! 0x08 u32 at[3]             the three kinds
//! 0x14 u32 cleared[2]        start and size of the points that only added lists write
//! 0x1C u32 at, u32 count     a point in each other cache line that added lists write
//!
//! single (0x40): matrix, u32 points, u32 to, u16 bone, u16 count, u8 skip
//! double (0x74): 2 matrices, u32 points, u32 weights, u32 to, u16 bones[2], u16 count, u8 skip
//! added (0x44): matrix, u32 points, u32 numbers, u32 to, u32 weights, u16 bone, u16 count
//! ```
//!
//! The matrices are for the game to fill in. `to` is where the first cache line goes, and the
//! first point is `skip` bytes into it. Bones are numbered in the order `anim::bone_order` gives.

use std::collections::BTreeMap;

use anyhow::{ensure, Context, Result};

/// A cache line, which everything the processor loads starts on.
const LINE: usize = 32;
/// The size of a point with its normal.
const POINT: usize = 12;
const HEADER: usize = 0x24;
const SINGLE: usize = 0x40;
const DOUBLE: usize = 0x74;
const ADDED: usize = 0x44;
/// The most points of a run: what fits in the processor's fast memory with one skipped start.
const LONGEST: [usize; 3] = [681, 340, 340];
/// The game's loops need two points in a run. No original has fewer than three.
const SHORTEST: usize = 3;
/// What the weights of a point add up to.
pub const WHOLE: u16 = 256;

/// A point and its normal, in the model's number format.
pub type Point = [i16; 6];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Single {
    pub bone: u16,
    pub first: usize,
    pub count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Double {
    pub bones: [u16; 2],
    pub first: usize,
    pub weights: Vec<[u8; 2]>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Added {
    pub bone: u16,
    pub numbers: Vec<u16>,
    pub weights: Vec<u8>,
    /// the points at rest
    pub points: Vec<Point>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Skin {
    /// the fraction bits of the model's points
    pub shift: u8,
    /// The model's points at rest, up to those that only added lists write.
    pub points: Vec<Point>,
    pub singles: Vec<Single>,
    pub doubles: Vec<Double>,
    pub added: Vec<Added>,
    /// start and size, in bytes
    pub cleared: [u32; 2],
    pub flushed: Vec<u16>,
}

/// Whether a file's section is a skin. Morph files (see `morph.rs`) start much like one.
pub fn is_skin(data: &[u8], base: usize) -> bool {
    let Some(h) = data.get(base..).and_then(|d| d.first_chunk::<HEADER>()) else {
        return false;
    };
    let count = |at: usize| u32::from(u16::from_be_bytes([h[at], h[at + 1]]));
    let at = |at: usize| u32::from_be_bytes([h[at], h[at + 1], h[at + 2], h[at + 3]]);
    let total = count(0) + count(2) + count(4);
    let first = if count(0) == 0 { at(0xC) } else { at(8) };
    first as usize == HEADER && (1..=16).contains(&h[6]) && total > 0 && total < 4096
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn bytes(&self, at: usize, n: usize) -> Result<&[u8]> {
        at.checked_add(n)
            .and_then(|end| self.0.get(at..end))
            .with_context(|| format!("{n} bytes at {at:#x} are past the end of the skin"))
    }

    fn u16(&self, at: usize) -> Result<u16> {
        Ok(u16::from_be_bytes(self.bytes(at, 2)?.try_into()?))
    }

    fn u32(&self, at: usize) -> Result<usize> {
        Ok(u32::from_be_bytes(self.bytes(at, 4)?.try_into()?) as usize)
    }

    fn u16s(&self, at: usize, n: usize) -> Result<Vec<u16>> {
        let all = self.bytes(at, 2 * n)?.as_chunks::<2>().0;
        Ok(all.iter().map(|b| u16::from_be_bytes(*b)).collect())
    }

    fn points(&self, at: usize, n: usize) -> Result<Vec<Point>> {
        let all = self.bytes(at, POINT * n)?.as_chunks::<POINT>().0;
        Ok(all.iter().map(point).collect())
    }
}

fn point(b: &[u8; POINT]) -> Point {
    std::array::from_fn(|i| i16::from_be_bytes([b[2 * i], b[2 * i + 1]]))
}

/// A model's array of points with their normals.
pub fn points(data: &[u8]) -> Vec<Point> {
    data.as_chunks::<POINT>().0.iter().map(point).collect()
}

fn whole(bytes: usize) -> Result<usize> {
    ensure!(
        bytes.is_multiple_of(POINT),
        "a run of the skin starts inside a point"
    );
    Ok(bytes / POINT)
}

impl Skin {
    pub fn read(section: &[u8]) -> Result<Skin> {
        ensure!(is_skin(section, 0), "this is not a skin");
        let r = Reader(section);
        let mut out = Skin {
            shift: section[6],
            cleared: [r.u32(0x14)? as u32, r.u32(0x18)? as u32],
            ..Skin::default()
        };
        // where the model's first point is among the points at rest, and the end of the last run
        let mut start = None;
        let mut end = 0;
        let mut place = |from: usize, to: usize, skip: usize, count: usize| {
            let first = whole(to + skip)?;
            let at = from.checked_sub(to).context("a run of the skin is lost")?;
            ensure!(
                *start.get_or_insert(at) == at,
                "the skin's points are not laid out like the model's"
            );
            end = end.max(first + count);
            anyhow::Ok(first)
        };
        for i in 0..usize::from(r.u16(0)?) {
            let rec = r.u32(8)? + SINGLE * i + 0x30;
            let count = usize::from(r.u16(rec + 10)?);
            let skip = usize::from(r.bytes(rec + 12, 1)?[0]);
            out.singles.push(Single {
                bone: r.u16(rec + 8)?,
                first: place(r.u32(rec)?, r.u32(rec + 4)?, skip, count)?,
                count,
            });
        }
        for i in 0..usize::from(r.u16(2)?) {
            let rec = r.u32(0xC)? + DOUBLE * i + 0x60;
            let count = usize::from(r.u16(rec + 16)?);
            let skip = usize::from(r.bytes(rec + 18, 1)?[0]);
            let weights = r.bytes(r.u32(rec + 4)?, 2 * count)?;
            out.doubles.push(Double {
                bones: [r.u16(rec + 12)?, r.u16(rec + 14)?],
                first: place(r.u32(rec)?, r.u32(rec + 8)?, skip, count)?,
                weights: weights.as_chunks::<2>().0.to_vec(),
            });
        }
        for i in 0..usize::from(r.u16(4)?) {
            let rec = r.u32(0x10)? + ADDED * i + 0x30;
            let count = usize::from(r.u16(rec + 18)?);
            let base = whole(r.u32(rec + 8)?)?;
            let mut numbers = r.u16s(r.u32(rec + 4)?, count)?;
            for n in &mut numbers {
                *n = u16::try_from(usize::from(*n) + base)?;
            }
            out.added.push(Added {
                bone: r.u16(rec + 16)?,
                numbers,
                weights: r.bytes(r.u32(rec + 12)?, count)?.to_vec(),
                points: r.points(r.u32(rec)?, count)?,
            });
        }
        if let Some(at) = start {
            let end = match out.cleared {
                [_, 0] => end,
                [to, _] => end.max(whole(to as usize)?),
            };
            out.points = r.points(at, end)?;
        }
        out.flushed = r.u16s(r.u32(0x1C)?, r.u32(0x20)?)?;
        Ok(out)
    }

    /// The skin as a file section, laid out as Nintendo's converter did.
    pub fn write(&self) -> Result<Vec<u8>> {
        let mut out = vec![0; HEADER];
        let counts = [self.singles.len(), self.doubles.len(), self.added.len()];
        let mut at = HEADER;
        for (i, (count, size)) in counts.into_iter().zip([SINGLE, DOUBLE, ADDED]).enumerate() {
            let n = u16::try_from(count).context("the skin has too many runs")?;
            out[2 * i..2 * i + 2].copy_from_slice(&n.to_be_bytes());
            if count > 0 {
                set(&mut out, 8 + 4 * i, at);
            }
            at += count * size;
        }
        out[6] = self.shift;
        out[7] = 0x30 | self.shift;
        set(&mut out, 0x14, self.cleared[0] as usize);
        set(&mut out, 0x18, self.cleared[1] as usize);
        set(&mut out, 0x20, self.flushed.len());
        out.resize(at.next_multiple_of(LINE), 0);

        let start = out.len();
        put(&mut out, &self.points);
        if !self.flushed.is_empty() {
            let at = out.len();
            set(&mut out, 0x1C, at);
            out.extend(self.flushed.iter().flat_map(|n| n.to_be_bytes()));
            line(&mut out);
        }
        // the start of a run's cache line, and how far into it the run starts
        let place = |first: usize| {
            let to = first * POINT / LINE * LINE;
            (to, first * POINT - to)
        };
        let mut rec = HEADER;
        for s in &self.singles {
            let (to, skip) = place(s.first);
            set(&mut out, rec + 0x30, start + to);
            set(&mut out, rec + 0x34, to);
            short(&mut out, rec + 0x38, s.bone);
            short(&mut out, rec + 0x3A, u16::try_from(s.count)?);
            out[rec + 0x3C] = skip as u8;
            rec += SINGLE;
        }
        for d in &self.doubles {
            let (to, skip) = place(d.first);
            let weights = out.len();
            out.extend(d.weights.as_flattened());
            line(&mut out);
            set(&mut out, rec + 0x60, start + to);
            set(&mut out, rec + 0x64, weights);
            set(&mut out, rec + 0x68, to);
            short(&mut out, rec + 0x6C, d.bones[0]);
            short(&mut out, rec + 0x6E, d.bones[1]);
            short(&mut out, rec + 0x70, u16::try_from(d.weights.len())?);
            out[rec + 0x72] = skip as u8;
            rec += DOUBLE;
        }
        for a in &self.added {
            let at = out.len();
            set(&mut out, rec + 0x30, at);
            put(&mut out, &a.points);
            let at = out.len();
            set(&mut out, rec + 0x34, at);
            out.extend(a.numbers.iter().flat_map(|n| n.to_be_bytes()));
            line(&mut out);
            let at = out.len();
            set(&mut out, rec + 0x3C, at);
            out.extend(&a.weights);
            line(&mut out);
            short(&mut out, rec + 0x40, a.bone);
            short(&mut out, rec + 0x42, u16::try_from(a.numbers.len())?);
            rec += ADDED;
        }
        Ok(out)
    }

    /// The bones of each point and their weights in 256ths, in the order the lists give them.
    pub fn weights(&self) -> BTreeMap<usize, Vec<(u16, u16)>> {
        let mut out: BTreeMap<usize, Vec<(u16, u16)>> = BTreeMap::new();
        let mut add = |i: usize, bone: u16, weight: u16| {
            if weight == 0 {
                return;
            }
            let all = out.entry(i).or_default();
            match all.iter_mut().find(|w| w.0 == bone) {
                Some(w) => w.1 += weight,
                None => all.push((bone, weight)),
            }
        };
        for s in &self.singles {
            (s.first..s.first + s.count).for_each(|i| add(i, s.bone, WHOLE));
        }
        for d in &self.doubles {
            for (i, w) in d.weights.iter().enumerate() {
                add(d.first + i, d.bones[0], w[0].into());
                add(d.first + i, d.bones[1], w[1].into());
            }
        }
        for a in &self.added {
            for (&i, &w) in a.numbers.iter().zip(&a.weights) {
                add(i.into(), a.bone, w.into());
            }
        }
        out
    }
}

/// For each point that a skin moves, its bones and how much of the point moves with each. That
/// adds up to 1.
pub type SkinWeights = BTreeMap<usize, Vec<(u16, f64)>>;

/// The weights for other programs, which know up to four bones for a point.
pub fn four(weights: &BTreeMap<usize, Vec<(u16, u16)>>) -> SkinWeights {
    let four = |w: &Vec<(u16, u16)>| {
        let mut w = w.clone();
        w.sort_by_key(|w| std::cmp::Reverse(w.1));
        w.truncate(4);
        let total: f64 = w.iter().map(|w| f64::from(w.1)).sum();
        w.iter().map(|&(b, w)| (b, f64::from(w) / total)).collect()
    };
    weights.iter().map(|(&i, w)| (i, four(w))).collect()
}

fn set(out: &mut [u8], at: usize, v: usize) {
    out[at..at + 4].copy_from_slice(&(v as u32).to_be_bytes());
}

fn short(out: &mut [u8], at: usize, v: u16) {
    out[at..at + 2].copy_from_slice(&v.to_be_bytes());
}

fn line(out: &mut Vec<u8>) {
    out.resize(out.len().next_multiple_of(LINE), 0);
}

fn put(out: &mut Vec<u8>, points: &[Point]) {
    out.extend(points.as_flattened().iter().flat_map(|v| v.to_be_bytes()));
    line(out);
}

/// Weights in 256ths, the largest first. They add up to a whole.
pub fn shares(weights: &[(u16, f32)]) -> Result<Vec<(u16, u16)>> {
    let mut all: Vec<(u16, f32)> = Vec::new();
    for &(bone, w) in weights {
        ensure!(w.is_finite(), "a weight isn't a number");
        match all.iter_mut().find(|a| a.0 == bone) {
            Some(a) => a.1 += w.max(0.0),
            None => all.push((bone, w.max(0.0))),
        }
    }
    let total: f32 = all.iter().map(|a| a.1).sum();
    ensure!(total > 0.0, "a point that no bone moves");
    let share = |w: f32| (w / total * f32::from(WHOLE)).round() as u16;
    let mut out: Vec<(u16, u16)> = all.iter().map(|a| (a.0, share(a.1))).collect();
    out.retain(|a| a.1 > 0);
    out.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let rest: u16 = out[1..].iter().map(|a| a.1).sum();
    out[0].1 = WHOLE - rest;
    Ok(out)
}

/// The skin for `points`, which move with the bones that `weights` has for each.
///
/// Also returns the order the model has to have its points in: the number of the point that goes
/// to each place, or None for a gap.
pub fn bind(
    points: &[Point],
    weights: &[Vec<(u16, u16)>],
    shift: u8,
) -> Result<(Skin, Vec<Option<usize>>)> {
    let mut single: BTreeMap<u16, Vec<usize>> = BTreeMap::new();
    let mut double: BTreeMap<[u16; 2], Vec<usize>> = BTreeMap::new();
    for (i, w) in weights.iter().enumerate() {
        match w[..] {
            [] => anyhow::bail!("a point that no bone moves"),
            [(bone, _)] => single.entry(bone).or_default().push(i),
            [(a, _), (b, _), ..] => double.entry([a.min(b), a.max(b)]).or_default().push(i),
        }
    }

    let mut skin = Skin {
        shift,
        ..Skin::default()
    };
    let mut order: Vec<Option<usize>> = Vec::new();
    // puts a run where no other touches its cache lines, and returns its start
    let mut lay = |run: &[usize]| {
        let end = order.len() * POINT;
        while !order.is_empty() && order.len() * POINT / LINE <= (end - 1) / LINE {
            order.push(None);
        }
        let first = order.len();
        order.extend(run.iter().map(|&i| Some(i)));
        first
    };
    // a run that is too short has its last point more than once
    let runs = |all: &[usize], longest: usize| -> Vec<Vec<usize>> {
        let mut out: Vec<Vec<usize>> = all.chunks(longest).map(<[usize]>::to_vec).collect();
        for run in &mut out {
            let last = run[run.len() - 1];
            run.resize(run.len().max(SHORTEST), last);
        }
        out
    };
    for (&bone, all) in &single {
        for run in runs(all, LONGEST[0]) {
            skin.singles.push(Single {
                bone,
                first: lay(&run),
                count: run.len(),
            });
        }
    }
    let mut added: BTreeMap<u16, Vec<(usize, u8)>> = BTreeMap::new();
    for (&bones, all) in &double {
        for run in runs(all, LONGEST[1]) {
            let first = lay(&run);
            let share = |i: usize, bone: u16| {
                let w = weights[i].iter().find(|w| w.0 == bone);
                w.map_or(0, |w| w.1 as u8)
            };
            for (n, &i) in run.iter().enumerate() {
                for &(bone, w) in &weights[i][2..] {
                    added.entry(bone).or_default().push((first + n, w as u8));
                }
            }
            skin.doubles.push(Double {
                bones,
                first,
                weights: run.iter().map(|&i| bones.map(|b| share(i, b))).collect(),
            });
        }
    }
    ensure!(
        order.len() <= usize::from(u16::MAX),
        "the body has too many points: {}, and there is room for 65,535",
        points.len()
    );
    skin.points = order
        .iter()
        .map(|i| i.map_or([0; 6], |i| points[i]))
        .collect();
    for (bone, all) in added {
        for run in all.chunks(LONGEST[2]) {
            skin.added.push(Added {
                bone,
                numbers: run.iter().map(|a| a.0 as u16).collect(),
                weights: run.iter().map(|a| a.1).collect(),
                points: run.iter().map(|a| skin.points[a.0]).collect(),
            });
        }
    }
    // the first point that starts in each line, since a line's address has to be named by a point
    let mut lines: Vec<usize> = skin
        .added
        .iter()
        .flat_map(|a| &a.numbers)
        .flat_map(|&n| {
            let at = usize::from(n) * POINT;
            [at / LINE, (at + POINT - 1) / LINE]
        })
        .collect();
    lines.sort_unstable();
    lines.dedup();
    skin.flushed = lines
        .into_iter()
        .map(|l| (l * LINE).div_ceil(POINT) as u16)
        .collect();
    Ok((skin, order))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(i: usize) -> Point {
        [i as i16, 2 * i as i16, -(i as i16), 0, 1024, 0]
    }

    /// 700 points with one bone, 5 between two, 1 between two others, and 2 with four.
    fn body() -> (Vec<Point>, Vec<Vec<(u16, u16)>>) {
        let mut weights = vec![vec![(3, WHOLE)]; 700];
        weights.extend(vec![vec![(2, 200), (1, 56)]; 5]);
        weights.push(vec![(1, 128), (3, 128)]);
        weights.extend(vec![vec![(1, 100), (2, 80), (3, 70), (0, 6)]; 2]);
        ((0..weights.len()).map(at).collect(), weights)
    }

    #[test]
    fn a_skin_is_read_as_it_was_written() {
        let (points, weights) = body();
        let (skin, order) = bind(&points, &weights, 10).unwrap();
        let file = skin.write().unwrap();
        assert!(is_skin(&file, 0));
        assert_eq!(Skin::read(&file).unwrap(), skin);
        let sorted = |w: &[(u16, u16)]| {
            let mut w = w.to_vec();
            w.sort_unstable();
            w
        };
        let read = skin.weights();
        for (to, from) in order.iter().enumerate() {
            match from {
                Some(i) => assert_eq!(sorted(&read[&to]), sorted(&weights[*i])),
                None => assert!(!read.contains_key(&to)),
            }
        }
        // every point has a place
        assert!((0..points.len()).all(|i| order.contains(&Some(i))));
    }

    #[test]
    fn runs_keep_to_what_the_game_can_do() {
        let (points, weights) = body();
        let (skin, _) = bind(&points, &weights, 10).unwrap();
        let mut runs: Vec<(usize, usize)> = Vec::new();
        runs.extend(skin.singles.iter().map(|s| (s.first, s.count)));
        runs.extend(skin.doubles.iter().map(|d| (d.first, d.weights.len())));
        assert_eq!(skin.singles.len(), 2);
        assert!(runs.iter().all(|r| r.1 >= SHORTEST));
        let lines = |r: &(usize, usize)| (r.0 * 12 / 32, ((r.0 + r.1) * 12 - 1) / 32);
        for (i, a) in runs.iter().enumerate() {
            assert!((lines(a).1 - lines(a).0 + 1) * 32 <= 0x2000);
            for b in &runs[..i] {
                assert!(lines(b).1 < lines(a).0, "two runs share a line");
            }
        }
        // what the added lists write is put back into memory
        let flushed: Vec<usize> = skin
            .flushed
            .iter()
            .map(|&n| usize::from(n) * 12 / 32)
            .collect();
        for n in skin.added.iter().flat_map(|a| &a.numbers) {
            assert!(flushed.contains(&(usize::from(*n) * 12 / 32)));
            assert!(flushed.contains(&((usize::from(*n) * 12 + 11) / 32)));
        }
    }

    #[test]
    fn weights_add_up() {
        let s = shares(&[(4, 0.333), (7, 0.333), (9, 0.333), (2, 0.0001)]).unwrap();
        assert_eq!(s.iter().map(|w| w.1).sum::<u16>(), WHOLE);
        assert_eq!(s.len(), 3);
        assert_eq!(shares(&[(1, 0.5), (1, 0.7)]).unwrap(), [(1, WHOLE)]);
        assert!(shares(&[(1, 0.0)]).is_err());
    }

    #[test]
    fn other_sections_are_not_skins() {
        assert!(!is_skin(&[0; 0x40], 0));
        assert!(!is_skin(&[0, 4], 0));
        // a morph file: its list of groups is where a skin has its first list
        let mut morph = [0; 0x40];
        morph[..12].copy_from_slice(&[0, 4, 0, 1, 0, 1, 0, 0, 0, 0, 0, 0x24]);
        assert!(!is_skin(&morph, 0));
    }
}
