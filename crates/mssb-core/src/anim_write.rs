//! Writes animation files (`ANIMBank`, see `anim.rs` for the layout).
//!
//! The game finds nothing in a bank by its own offsets alone: it takes the tracks to follow the
//! sequences, and the keys to follow the tracks (`ANIMGet`). What the keys point at can be
//! anywhere after that, and keys with the same values share them.
//!
//! [`RawBank`] keeps every track as the bytes it is made of, so tracks that nobody changes are
//! written back as they were.

use std::collections::HashMap;

use anyhow::{bail, ensure, Context, Result};

use crate::anim::{is_bank, number_size, numbers, Key, Track};
use crate::anim_curve::{apart, Mode};

pub(crate) const TRANS: u8 = 1;
pub(crate) const SCALE: u8 = 2;
pub(crate) const QUAT: u8 = 8;
/// The axes that a prop's scale is along, as a quaternion.
const SCALE_AXES: u8 = 0x20;
/// A key count is 16 bits, for the whole bank.
const MOST_KEYS: usize = 0xFFFF;

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RawKey {
    time: f32,
    setting: Vec<u8>,
    tangents: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RawTrack {
    pub bone: u16,
    pub length: f32,
    numbers: u8,
    parts: u8,
    steps: u8,
    replaces: u8,
    pub keys: Vec<RawKey>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RawSequence {
    name: Vec<u8>,
    pub tracks: Vec<RawTrack>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RawBank {
    version: [u8; 4],
    id: [u8; 2],
    pub sequences: Vec<RawSequence>,
}

fn bytes(data: &[u8], at: usize, n: usize) -> Result<&[u8]> {
    at.checked_add(n)
        .and_then(|end| data.get(at..end))
        .context("the animation file is cut short")
}

fn word(data: &[u8], at: usize) -> Result<usize> {
    Ok(u32::from_be_bytes(bytes(data, at, 4)?.try_into()?) as usize)
}

fn half(data: &[u8], at: usize) -> Result<usize> {
    Ok(u16::from_be_bytes(bytes(data, at, 2)?.try_into()?).into())
}

fn float(data: &[u8], at: usize) -> Result<f32> {
    Ok(f32::from_be_bytes(bytes(data, at, 4)?.try_into()?))
}

/// How many bytes a key's values and its tangents take.
fn sizes(numbers: u8, parts: u8, steps: u8) -> (usize, usize) {
    let n = number_size(numbers >> 4);
    let has = |p: u8| parts & p != 0;
    let mut values = 0;
    let mut tangents = 0;
    let mut vector = |bits: u8| {
        values += 3 * n;
        tangents += match Mode::vector(bits) {
            Mode::Bezier => 6 * n,
            Mode::Hermite => 6 * n + 4,
            _ => 0,
        };
    };
    if has(SCALE) {
        vector(steps >> 2);
    }
    if has(TRANS) {
        vector(steps);
    }
    if has(SCALE_AXES) {
        values += 4 * n;
    }
    if has(QUAT) {
        values += 8;
        tangents += match Mode::rotation(steps >> 4) {
            Some(Mode::Squad) => 16,
            Some(Mode::SquadEase) => 20,
            _ => 0,
        };
    }
    (values, tangents)
}

impl RawBank {
    /// The bank that is all of `data`.
    pub fn read(data: &[u8]) -> Result<RawBank> {
        ensure!(is_bank(data, 0), "this is not an animation file");
        ensure!(
            word(data, 16)? == 0,
            "the animation file has data that the editor doesn't know"
        );
        let mut sequences = Vec::new();
        for s in 0..half(data, 10)? {
            let at = 24 + 12 * s;
            let name = match word(data, at)? {
                0 => Vec::new(),
                n => {
                    let rest = data.get(n..).context("the animation file is cut short")?;
                    let end = rest.iter().position(|&b| b == 0);
                    rest[..end.context("the animation file is cut short")?].to_vec()
                }
            };
            let first = word(data, at + 4)?;
            let tracks = (0..half(data, at + 8)?).map(|t| track(data, first + 16 * t));
            sequences.push(RawSequence {
                name,
                tracks: tracks.collect::<Result<_>>()?,
            });
        }
        Ok(RawBank {
            version: bytes(data, 0, 4)?.try_into()?,
            id: bytes(data, 8, 2)?.try_into()?,
            sequences,
        })
    }

    /// A bank of the same kind with only this animation.
    pub fn with_only(&self, name: &str, tracks: Vec<RawTrack>) -> RawBank {
        RawBank {
            version: self.version,
            id: self.id,
            sequences: vec![RawSequence {
                name: name.as_bytes().to_vec(),
                tracks,
            }],
        }
    }

    pub fn write(&self) -> Result<Vec<u8>> {
        let tracks: usize = self.sequences.iter().map(|s| s.tracks.len()).sum();
        let all = self.sequences.iter().flat_map(|s| &s.tracks);
        let keys: usize = all.map(|t| t.keys.len()).sum();
        ensure!(
            keys <= MOST_KEYS && tracks <= MOST_KEYS,
            "the animation file would have {keys} keys, {} more than the {MOST_KEYS} that fit in \
             one. Use fewer keys",
            keys.saturating_sub(MOST_KEYS)
        );
        let tracks_at = 24 + 12 * self.sequences.len();
        let keys_at = tracks_at + 16 * tracks;
        let mut out = Vec::with_capacity(keys_at + 12 * keys);
        out.extend(self.version);
        out.extend(24u32.to_be_bytes());
        out.extend(self.id);
        for n in [self.sequences.len(), tracks, keys] {
            out.extend(u16::try_from(n)?.to_be_bytes());
        }
        out.resize(keys_at + 12 * keys, 0);
        let put = |out: &mut Vec<u8>, at: usize, b: &[u8]| {
            out[at..at + b.len()].copy_from_slice(b);
        };
        let mut shared: HashMap<(&[u8], usize), u32> = HashMap::new();
        let (mut track_at, mut key_at) = (tracks_at, keys_at);
        for (s, q) in self.sequences.iter().enumerate() {
            let at = 24 + 12 * s;
            put(&mut out, at + 4, &u32::try_from(track_at)?.to_be_bytes());
            put(
                &mut out,
                at + 8,
                &u16::try_from(q.tracks.len())?.to_be_bytes(),
            );
            for t in &q.tracks {
                let mut head = Vec::with_capacity(16);
                head.extend(t.length.to_be_bytes());
                head.extend(u32::try_from(key_at)?.to_be_bytes());
                head.extend(u16::try_from(t.keys.len())?.to_be_bytes());
                head.extend(t.bone.to_be_bytes());
                head.extend([t.numbers, t.parts, t.steps, t.replaces]);
                put(&mut out, track_at, &head);
                track_at += 16;
                // floats start at a multiple of 4, as everything else does at one of 2
                let even = if t.numbers >> 4 == 4 { 4 } else { 2 };
                for k in &t.keys {
                    put(&mut out, key_at, &k.time.to_be_bytes());
                    for (i, b) in [&k.setting, &k.tangents].into_iter().enumerate() {
                        let to = if b.is_empty() {
                            0
                        } else if let Some(&to) = shared.get(&(b.as_slice(), even)) {
                            to
                        } else {
                            out.resize(out.len().next_multiple_of(even), 0);
                            let to = u32::try_from(out.len())?;
                            out.extend(b);
                            shared.insert((b, even), to);
                            to
                        };
                        put(&mut out, key_at + 4 + 4 * i, &to.to_be_bytes());
                    }
                    key_at += 12;
                }
            }
        }
        let mut names: HashMap<&[u8], u32> = HashMap::new();
        for (s, q) in self.sequences.iter().enumerate() {
            let to = match names.get(q.name.as_slice()) {
                Some(&to) => to,
                None => {
                    let to = u32::try_from(out.len())?;
                    out.extend(&q.name);
                    out.push(0);
                    names.insert(&q.name, to);
                    to
                }
            };
            put(&mut out, 24 + 12 * s, &to.to_be_bytes());
        }
        Ok(out)
    }
}

fn track(data: &[u8], at: usize) -> Result<RawTrack> {
    let head = bytes(data, at, 16)?;
    let [numbers, parts, steps, replaces] = [head[12], head[13], head[14], head[15]];
    ensure!(
        parts & !(TRANS | SCALE | QUAT | SCALE_AXES) == 0
            && (parts & QUAT == 0 || Mode::rotation(steps >> 4).is_some()),
        "the animation file has a kind of track that the editor doesn't know"
    );
    let (values, tangents) = sizes(numbers, parts, steps);
    let first = word(data, at + 4)?;
    let keys = (0..half(data, at + 8)?).map(|k| {
        let at = first + 12 * k;
        Ok(RawKey {
            time: float(data, at)?,
            setting: bytes(data, word(data, at + 4)?, values)?.to_vec(),
            tangents: match tangents {
                0 => Vec::new(),
                n => bytes(data, word(data, at + 8)?, n)?.to_vec(),
            },
        })
    });
    Ok(RawTrack {
        bone: half(data, at + 10)? as u16,
        length: float(data, at)?,
        numbers,
        parts,
        steps,
        replaces,
        keys: keys.collect::<Result<_>>()?,
    })
}

/// How a track's numbers are stored: with as many bits after the point as the largest leaves room
/// for, or as floats when that is too few.
fn number_kind(keys: &[Key]) -> u8 {
    let values = keys.iter().flat_map(|k| [k.trans, k.scale]).flatten();
    let most = values.flatten().fold(0.0, |m: f64, v| m.max(v.abs()));
    // 10 bits keep a number to half a thousandth
    match (10..=14)
        .rev()
        .find(|&f| most * f64::from(1u32 << f) < 32767.0)
    {
        Some(f) => 3 << 4 | f as u8,
        None => 4 << 4,
    }
}

fn put_numbers(out: &mut Vec<u8>, values: &[f64], numbers: u8) {
    for v in values {
        if numbers >> 4 == 4 {
            out.extend((*v as f32).to_be_bytes());
        } else {
            let n = v * f64::from(1u32 << (numbers & 0xF));
            out.extend((n.round().clamp(-32768.0, 32767.0) as i16).to_be_bytes());
        }
    }
}

impl RawTrack {
    /// A track from keys with straight steps, or ones that hold. `old` is the bone's track before,
    /// or another one of the sequence.
    pub fn new(track: &Track, old: Option<&RawTrack>) -> Result<RawTrack> {
        let first = track.keys.first().context("a track without keys")?;
        let hold = |m: Mode| m == Mode::Hold;
        let mut parts = 0;
        let mut steps = 0;
        if first.trans.is_some() {
            parts |= TRANS;
            steps |= u8::from(!hold(track.trans_mode));
        }
        if first.scale.is_some() {
            parts |= SCALE;
            steps |= u8::from(!hold(track.scale_mode)) << 2;
        }
        if first.quat.is_some() {
            parts |= QUAT;
            steps |= if hold(track.quat_mode) { 0 } else { 6 << 4 };
        }
        if parts == 0 {
            bail!("a track that moves nothing");
        }
        // the axes of a scale stay those of the first key
        let mut axes = Vec::new();
        if let Some(o) = old.filter(|o| o.bone == track.bone && parts & SCALE != 0) {
            if o.parts & SCALE_AXES != 0 && o.parts & SCALE != 0 {
                parts |= SCALE_AXES;
                axes = o.axes()?;
            }
        }
        let numbers = number_kind(&track.keys);
        let keys = track.keys.iter().map(|k| {
            let mut setting = Vec::new();
            if let Some(v) = k.scale {
                put_numbers(&mut setting, &v, numbers);
            }
            put_numbers(&mut setting, &axes, numbers);
            if let Some(q) = k.quat {
                let n = q.iter().map(|x| x * x).sum::<f64>().sqrt().max(1e-9);
                put_numbers(&mut setting, &q.map(|x| x / n), 3 << 4 | 14);
            }
            if let Some(v) = k.trans {
                put_numbers(&mut setting, &v, numbers);
            }
            RawKey {
                time: k.time as f32,
                setting,
                tangents: Vec::new(),
            }
        });
        Ok(RawTrack {
            bone: track.bone,
            length: track.duration as f32,
            numbers,
            parts,
            steps,
            replaces: old.map_or(1, |o| o.replaces),
            keys: keys.collect(),
        })
    }

    /// The axes of its scale at the first key.
    fn axes(&self) -> Result<Vec<f64>> {
        let kind = self.numbers >> 4;
        let n = number_size(kind);
        let set = &self.keys.first().context("a track without keys")?.setting;
        let frac = f64::from(1u32 << (self.numbers & 0xF));
        let read = numbers::<4>(set, 3 * n, kind, frac);
        Ok(read.context("the animation file is cut short")?.to_vec())
    }
}

/// The frames of a track that are needed as keys, for steps that are nowhere off by more than
/// `anim_curve`'s limits. Rotations are turned the way that makes each step the short one.
pub(crate) fn fewer_keys(track: &mut Track) {
    for i in 1..track.keys.len() {
        let before = track.keys[i - 1].quat;
        if let (Some(p), Some(q)) = (before, track.keys[i].quat) {
            if p.iter().zip(q).map(|(a, b)| a * b).sum::<f64>() < 0.0 {
                track.keys[i].quat = Some(q.map(|v| -v));
            }
        }
    }
    let n = track.keys.len();
    if n < 3 {
        return;
    }
    let mut keep = vec![false; n];
    (keep[0], keep[n - 1]) = (true, true);
    let mut spans = vec![(0, n - 1)];
    let mut step = Track {
        keys: Vec::new(),
        ..track.clone()
    };
    while let Some((a, b)) = spans.pop() {
        step.keys = vec![track.keys[a].clone(), track.keys[b].clone()];
        let off = |i: usize| {
            let k = &track.keys[i];
            step.at(k.time).map_or(f64::MAX, |s| apart(k, &s))
        };
        let worst = (a + 1..b).map(|i| (off(i), i));
        let worst = worst.max_by(|x, y| x.0.total_cmp(&y.0).then(y.1.cmp(&x.1)));
        let Some((off, at)) = worst else { continue };
        if off > 1.0 {
            keep[at] = true;
            spans.extend([(a, at), (at, b)]);
        }
    }
    let mut keep = keep.into_iter();
    track.keys.retain(|_| keep.next().unwrap_or(true));
}

/// A whole animation file, taken apart and put together again.
pub fn rewritten(data: &[u8]) -> Result<Vec<u8>> {
    RawBank::read(data)?.write()
}
