//! Port of zzzzdat/anim.py.
//!
//! Nintendo CharPipeline (C3) animation banks. `skin.rs` has the skins.
//!
//! **ANIM bank** (`ANIMBank`, version word 0x007B7960 like actors; offsets are
//! relative to the bank):
//!
//! ```text
//!     0x00 u32 version   0x04 ptr sequences   0x08 u16 bankID  u16 numSequences
//!     0x0C u16 numTracks u16 numKeyFrames     0x10 u32 userDataSize  ptr userData
//!     ANIMSequences (0xC): ptr name, ptr tracks, u16 totalTracks, pad
//!     ANIMTrack     (0x10): f32 animTime, ptr keyFrames, u16 totalFrames,
//!                           u16 trackID (= bone id), u8 quantizeInfo, u8 animType,
//!                           u8 interpolationType, u8 replaceHierarchyCtrl
//!     KeyFrame      (0xC): f32 time (frames), ptr setting, ptr interpolation
//! ```
//!
//! Worked out from the data (the SDK's flag names do not match what the
//! exporter wrote): the setting holds a quaternion first when animType & 8
//! (4 x s16, always 14 fraction bits) then a translation when animType & 1
//! (3 x s16, fraction bits = quantizeInfo & 0xF). The stadium props' tracks are
//! animType 0x2B (0x2A without a translation): a scale comes first (bit 2,
//! 3 x s16 at the track's fraction bits), then four s16 bit 0x20 adds (they
//! read like a scale-orientation quaternion and are ignored), then the
//! quaternion and the translation as before. Key 0 of every such track equals
//! its bone's rest scale, rotation and translation, which is how the order was
//! confirmed.
//! interpolationType packs how each part moves from key to key: bits 0-1 the
//! translation, bits 2-3 the scale, bits 4-6 the rotation. The interpolation
//! pointer leads to the tangents, in the order scale, rotation, translation.
//! `anim_curve.rs` works out what the game shows between the keys.

use std::collections::{HashMap, HashSet};

// The actor (ACT) pieces live in c3.rs; re-exported here for the callers that use them through anim.
use crate::anim_curve::{Curve, Mode, Tangents};
use crate::c3::{cstr, ACT_VERSION};
pub use crate::c3::{is_actor, parse_actor, Bone, Mat4};

pub const QUAT_SCALE: f64 = 16384.0;
/// Key times are frames; the game steps them at 30 a second (checked against play by the testers).
pub const FRAME_RATE: f64 = 30.0;

/// Python's `sum()` over floats (CPython 3.12 and later): Neumaier compensated
/// summation, so the rounding matches the Python backend bit for bit.
pub fn py_sum<I: IntoIterator<Item = f64>>(xs: I) -> f64 {
    let mut it = xs.into_iter();
    let Some(first) = it.next() else {
        return 0.0;
    };
    let mut f = 0.0 + first;
    let mut c = 0.0;
    for x in it {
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

#[derive(Debug, Clone, PartialEq)]
pub struct Key {
    /// frames
    pub time: f64,
    pub quat: Option<[f64; 4]>,
    pub trans: Option<[f64; 3]>,
    pub scale: Option<[f64; 3]>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Track {
    /// bone id (ANIMTrack.trackID)
    pub bone: u16,
    pub keys: Vec<Key>,
    pub duration: f64,
    pub quat_mode: Mode,
    pub trans_mode: Mode,
    pub scale_mode: Mode,
    /// The tangents at each key, or none when nothing in the track needs them.
    pub curves: Vec<Curve>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Sequence {
    pub name: String,
    pub tracks: Vec<Track>,
}

impl Sequence {
    /// The bones that the sequence moves, with the track for each. The game goes by a bone's number:
    /// every bone with that number follows the first track that has it. The bones without a number
    /// of their own all have 65535.
    pub fn moves<'a>(&'a self, bones: &[&'a Bone]) -> Vec<(&'a Track, &'a Bone)> {
        let mut seen = HashSet::new();
        let first = self.tracks.iter().filter(|t| seen.insert(t.bone));
        let mut out = Vec::new();
        for t in first {
            let own = bones.iter().filter(|b| b.id == t.bone);
            out.extend(own.map(|&b| (t, b)));
        }
        out
    }

    /// The longest track, 0.0 when there are no tracks (Python's `max(..., default=0.0)`).
    pub fn duration(&self) -> f64 {
        let mut it = self.tracks.iter().map(|t| t.duration);
        match it.next() {
            None => 0.0,
            Some(first) => it.fold(first, |m, x| if x > m { x } else { m }),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Bank {
    pub sequences: Vec<Sequence>,
    /// tracks with unsupported animType
    pub skipped: usize,
}

fn take<const N: usize>(data: &[u8], off: usize) -> Option<[u8; N]> {
    data.get(off..off.checked_add(N)?)?.try_into().ok()
}

fn u8_at(data: &[u8], off: usize) -> Option<u8> {
    take::<1>(data, off).map(|b| b[0])
}

fn u16_at(data: &[u8], off: usize) -> Option<u16> {
    take::<2>(data, off).map(u16::from_be_bytes)
}

fn i16_at(data: &[u8], off: usize) -> Option<i16> {
    take::<2>(data, off).map(i16::from_be_bytes)
}

fn u32_at(data: &[u8], off: usize) -> Option<u32> {
    take::<4>(data, off).map(u32::from_be_bytes)
}

fn f32_at(data: &[u8], off: usize) -> Option<f32> {
    take::<4>(data, off).map(f32::from_be_bytes)
}

/// `N` numbers as `GetData` reads them: a track's upper four bits give the type.
pub(crate) fn numbers<const N: usize>(
    data: &[u8],
    off: usize,
    kind: u8,
    frac: f64,
) -> Option<[f64; N]> {
    let mut out = [0.0; N];
    for (i, v) in out.iter_mut().enumerate() {
        *v = match kind {
            0 => f64::from(u8_at(data, off + i)?) / frac,
            1 => f64::from(u8_at(data, off + i)? as i8) / frac,
            2 => f64::from(u16_at(data, off + 2 * i)?) / frac,
            4 => f64::from(f32_at(data, off + 4 * i)?),
            _ => f64::from(i16_at(data, off + 2 * i)?) / frac,
        };
    }
    Some(out)
}

/// How many bytes one of those numbers takes.
pub(crate) fn number_size(kind: u8) -> usize {
    match kind {
        0 | 1 => 1,
        4 => 4,
        _ => 2,
    }
}

/// A key's tangents, and how many bytes they take.
fn tangents<const N: usize>(
    data: &[u8],
    at: usize,
    kind: u8,
    frac: f64,
    eased: bool,
) -> Option<(Tangents<N>, usize)> {
    let n = N * number_size(kind);
    let f = |o| numbers::<N>(data, o, kind, frac).map(|v| v.map(|x| x as f32));
    let mut t = Tangents {
        incoming: f(at)?,
        outgoing: f(at + n)?,
        ..Tangents::default()
    };
    if eased {
        let [a, b] = numbers(data, at + 2 * n, 3, QUAT_SCALE)?;
        (t.ease_in, t.ease_out) = (a as f32, b as f32);
    }
    Some((t, 2 * n + if eased { 4 } else { 0 }))
}

/// Whether a bank starts at `base`.
pub fn is_bank(data: &[u8], base: usize) -> bool {
    if base + 0x18 > data.len() || is_actor(data, base) {
        return false;
    }
    let (Some(v), Some(pseq), Some(nseq)) = (
        u32_at(data, base),
        u32_at(data, base + 4),
        u16_at(data, base + 10),
    ) else {
        return false;
    };
    v == ACT_VERSION
        && pseq == 0x18
        && 0 < nseq
        && nseq < 4096
        && base as u64 + pseq as u64 + nseq as u64 * 12 <= data.len() as u64
}

/// The bank at `base`, or None when there is none there.
pub fn parse_bank(data: &[u8], base: usize) -> Option<Bank> {
    if !is_bank(data, base) {
        return None;
    }
    let pseq = u32_at(data, base + 4)? as usize;
    let nseq = u16_at(data, base + 10)? as usize;
    let mut seqs = Vec::new();
    let mut skipped = 0;
    for s in 0..nseq {
        let rec = base + pseq + s * 12;
        let pname = u32_at(data, rec)? as usize;
        let ptracks = u32_at(data, rec + 4)? as usize;
        let ntracks = u16_at(data, rec + 8)? as usize;
        let name = if pname != 0 && base + pname < data.len() {
            cstr(data, base + pname)
        } else {
            String::new()
        };
        let mut tracks = Vec::new();
        for t in 0..ntracks {
            let at = base + ptracks + t * 16;
            if at + 16 > data.len() {
                break;
            }
            let atime = f32_at(data, at)?;
            let pkf = u32_at(data, at + 4)? as usize;
            let total = u16_at(data, at + 8)? as usize;
            let tid = u16_at(data, at + 10)?;
            let q = u8_at(data, at + 12)?;
            let aty = u8_at(data, at + 13)?;
            let ity = u8_at(data, at + 14)?;
            let has_q = aty & 8 != 0;
            let has_t = aty & 1 != 0;
            let has_s = aty & 2 != 0;
            let quat_mode = Mode::rotation(ity >> 4);
            if aty & !0x2B != 0 || !(has_q || has_t || has_s) || (has_q && quat_mode.is_none()) {
                skipped += 1;
                continue;
            }
            let frac = f64::from(1u32 << (q & 0xF));
            let (kind, size) = (q >> 4, number_size(q >> 4));
            let quat_mode = quat_mode.unwrap_or_default();
            let (trans_mode, scale_mode) = (Mode::vector(ity), Mode::vector(ity >> 2));
            let smooth = |m: Mode| !matches!(m, Mode::Hold | Mode::Linear);
            let curved = (has_s && smooth(scale_mode))
                || (has_q && smooth(quat_mode))
                || (has_t && smooth(trans_mode));
            let mut keys = Vec::new();
            let mut curves = Vec::new();
            for k in 0..total {
                let ko = base + pkf + k * 12;
                if ko + 12 > data.len() {
                    break;
                }
                let kt = f32_at(data, ko)?;
                let pset = u32_at(data, ko + 4)? as usize;
                let mut so = base + pset;
                let need = if has_s { 3 * size } else { 0 }
                    + if aty & 0x20 != 0 { 4 * size } else { 0 }
                    + if has_q { 8 } else { 0 }
                    + if has_t { 3 * size } else { 0 };
                if so + need > data.len() {
                    break;
                }
                let mut quat = None;
                let mut trans = None;
                let mut scale = None;
                if has_s {
                    scale = Some(numbers(data, so, kind, frac)?);
                    so += 3 * size;
                }
                if aty & 0x20 != 0 {
                    so += 4 * size;
                }
                if has_q {
                    quat = Some(numbers(data, so, 3, QUAT_SCALE)?);
                    so += 8;
                }
                if has_t {
                    trans = Some(numbers(data, so, kind, frac)?);
                }
                if curved {
                    // tangents that run past the end of the data count as none
                    let mut c = Curve::default();
                    let mut o = base + u32_at(data, ko + 8)? as usize;
                    if has_s && smooth(scale_mode) {
                        let eased = scale_mode == Mode::Hermite;
                        if let Some((t, n)) = tangents(data, o, kind, frac, eased) {
                            (c.scale, o) = (t, o + n);
                        }
                    }
                    if has_q && smooth(quat_mode) {
                        let eased = quat_mode == Mode::SquadEase;
                        if let Some((t, n)) = tangents(data, o, 3, QUAT_SCALE, eased) {
                            (c.quat, o) = (t, o + n);
                        }
                    }
                    if has_t && smooth(trans_mode) {
                        let eased = trans_mode == Mode::Hermite;
                        if let Some((t, _)) = tangents(data, o, kind, frac, eased) {
                            c.trans = t;
                        }
                    }
                    curves.push(c);
                }
                keys.push(Key {
                    time: f64::from(kt),
                    quat,
                    trans,
                    scale,
                });
            }
            if !keys.is_empty() {
                tracks.push(Track {
                    bone: tid,
                    keys,
                    duration: f64::from(atime),
                    quat_mode,
                    trans_mode,
                    scale_mode,
                    curves,
                });
            }
        }
        let name = if name.is_empty() {
            format!("sequence {}", s + 1)
        } else {
            name
        };
        seqs.push(Sequence { name, tracks });
    }
    Some(Bank {
        sequences: seqs,
        skipped,
    })
}

/// The names that a bank's sequences have in an export. The game goes by their numbers, and gives
/// many the same name, so the second of those is "name (2)".
pub fn unique_names(sequences: &[Sequence]) -> Vec<String> {
    let mut seen: HashMap<&str, usize> = HashMap::new();
    let numbered = sequences.iter().map(|s| {
        let n = seen.entry(&s.name).or_default();
        *n += 1;
        match *n {
            1 => s.name.clone(),
            n => format!("{} ({n})", s.name),
        }
    });
    numbered.collect()
}

/// A sequence that never moves, with the default tolerance (see `is_static_within`).
pub fn is_static(seq: &Sequence) -> bool {
    is_static_within(seq, 1e-4)
}

/// A sequence that never moves: every track holds the same value the whole
/// way through, so playing it only ever shows the rest pose. About a third of
/// the game's sequences are these placeholders - 24 tracks, 40 frames, nothing
/// changing - and they are not worth offering as something to play.
pub fn is_static_within(seq: &Sequence, eps: f64) -> bool {
    for tr in &seq.tracks {
        let Some(first) = tr.keys.first() else {
            continue;
        };
        for k in tr.keys.iter().skip(1) {
            if let (Some(fq), Some(kq)) = (first.quat, k.quat) {
                if fq.iter().zip(kq.iter()).any(|(a, b)| (b - a).abs() > eps) {
                    return false;
                }
            }
            if let (Some(ft), Some(kt)) = (first.trans, k.trans) {
                if ft.iter().zip(kt.iter()).any(|(a, b)| (b - a).abs() > eps) {
                    return false;
                }
            }
            if let (Some(fs), Some(ks)) = (first.scale, k.scale) {
                if fs.iter().zip(ks.iter()).any(|(a, b)| (b - a).abs() > 1e-3) {
                    return false;
                }
            }
        }
    }
    true
}

// ---------------------------------------------------------------- bones --

/// Bones in pre-order traversal of the actor's tree (the SDK's bone array
/// order, used by skin lists).
pub fn bone_order(bones: &[Bone]) -> Vec<&Bone> {
    let mut by_off: HashMap<u32, &Bone> = HashMap::new();
    for b in bones {
        by_off.insert(b.offset, b);
    }
    let mut out: Vec<&Bone> = Vec::new();
    let mut seen: HashSet<u32> = HashSet::new();

    fn visit<'a>(
        b: &'a Bone,
        by_off: &HashMap<u32, &'a Bone>,
        seen: &mut HashSet<u32>,
        out: &mut Vec<&'a Bone>,
    ) {
        if !seen.insert(b.offset) {
            return;
        }
        out.push(b);
        let mut c = if b.children != 0 {
            by_off.get(&b.children).copied()
        } else {
            None
        };
        // a sibling chain that loops back on itself stops here (c3.py looped forever)
        let mut chain: HashSet<u32> = HashSet::new();
        while let Some(cb) = c {
            if !chain.insert(cb.offset) {
                break;
            }
            visit(cb, by_off, seen, out);
            c = if cb.next != 0 {
                by_off.get(&cb.next).copied()
            } else {
                None
            };
        }
    }

    if let Some(first_root) = bones.iter().find(|b| b.parent == 0) {
        let mut r = Some(first_root);
        let mut chain: HashSet<u32> = HashSet::new();
        while let Some(rb) = r {
            if !chain.insert(rb.offset) {
                break;
            }
            visit(rb, &by_off, &mut seen, &mut out);
            r = if rb.next != 0 {
                by_off.get(&rb.next).copied()
            } else {
                None
            };
        }
    }
    for b in bones {
        visit(b, &by_off, &mut seen, &mut out);
    }
    out
}

#[cfg(test)]
#[allow(clippy::approx_constant)] // the fixtures carry the game's own 14-bit quaternion values
mod tests {
    use super::*;

    fn q16(x: f64, y: f64, z: f64, w: f64) -> Vec<u8> {
        [x, y, z, w]
            .iter()
            .flat_map(|v| ((v * 16384.0).round() as i16).to_be_bytes())
            .collect()
    }

    fn hs(vals: &[i16]) -> Vec<u8> {
        vals.iter().flat_map(|v| v.to_be_bytes()).collect()
    }

    fn cat(parts: &[Vec<u8>]) -> Vec<u8> {
        parts.concat()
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

    /// One sequence, two tracks: bone 1 rotates 90 degrees about Z over 10 frames
    /// (quat only), bone 0 translates (quat + trans, 14 fraction bits).
    fn bank() -> Vec<u8> {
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
    fn bank_parses() {
        let data = bank();
        assert!(is_bank(&data, 0) && !is_actor(&data, 0));
        let b = parse_bank(&data, 0).expect("bank");
        assert_eq!(b.sequences.len(), 1);
        assert_eq!(b.skipped, 0);
        let tr = |bone: u16| {
            b.sequences[0]
                .tracks
                .iter()
                .find(|t| t.bone == bone)
                .expect("track")
        };
        assert_eq!(tr(1).keys[0].quat, Some([0.0, 0.0, 0.0, 1.0]));
        assert_eq!(tr(1).keys[0].trans, None);
        let k1 = &tr(1).keys[1];
        assert!((k1.quat.expect("quat")[2] - 0.7071).abs() < 1e-3);
        assert_eq!(k1.time, 10.0);
        assert_eq!(tr(0).keys[1].trans, Some([1.0, 0.0, 0.0]));
        assert_eq!(tr(0).keys[1].quat, Some([0.0, 0.0, 0.0, 1.0]));
        assert_eq!(tr(1).quat_mode, Mode::Linear);
        assert_eq!(tr(0).trans_mode, Mode::Hermite);
        assert_eq!((tr(1).curves.len(), tr(0).curves.len()), (0, 2));
        assert_eq!(b.sequences[0].duration(), 10.0);
    }

    #[test]
    fn is_static_spots_a_sequence_that_never_moves() {
        let rest: Vec<Key> = [0.0, 20.0, 40.0]
            .iter()
            .map(|&t| Key {
                time: t,
                quat: Some([0.0, 0.0, 0.0, 1.0]),
                trans: Some([0.0, 1.0, 0.0]),
                scale: None,
            })
            .collect();
        let seq = |name: &str, tracks: Vec<Track>| Sequence {
            name: name.into(),
            tracks,
        };
        let track = |bone: u16, keys: Vec<Key>| Track {
            bone,
            keys,
            duration: 40.0,
            ..Track::default()
        };
        assert!(is_static(&seq("placeholder", vec![track(1, rest.clone())])));
        assert!(is_static(&seq("empty", vec![])));
        assert!(is_static(&seq(
            "one pose",
            vec![track(1, rest[..1].to_vec())]
        )));
        let mut moving = rest[..2].to_vec();
        moving.push(Key {
            time: 40.0,
            quat: Some([0.0, 0.0, 0.0, 1.0]),
            trans: Some([0.0, 1.5, 0.0]),
            scale: None,
        });
        assert!(!is_static(&seq("moves", vec![track(1, moving)])));
        let turn = vec![
            Key {
                time: 0.0,
                quat: Some([0.0, 0.0, 0.0, 1.0]),
                trans: None,
                scale: None,
            },
            Key {
                time: 40.0,
                quat: Some([0.0, 0.5, 0.0, 0.87]),
                trans: None,
                scale: None,
            },
        ];
        assert!(!is_static(&seq(
            "turns",
            vec![track(1, rest.clone()), track(2, turn)]
        )));
    }

    #[test]
    fn scaled_track_parses() {
        let seqs = 0x18u32;
        let tracks = seqs + 12;
        let kf = tracks + 16;
        let settings = kf + 2 * 12;
        let mut out = cat(&[
            u32b(ACT_VERSION),
            u32b(seqs),
            u16b(0),
            u16b(1),
            u16b(1),
            u16b(2),
            u32b(0),
            u32b(0),
        ]);
        out.extend(cat(&[u32b(0), u32b(tracks), u16b(1), u16b(0)]));
        out.extend(cat(&[
            f32b(10.0),
            u32b(kf),
            u16b(2),
            u16b(0),
            vec![0x3C, 0x2B, 0x47, 1],
        ]));
        let mut body = Vec::new();
        let mut keys = Vec::new();
        for (t, sc, tr) in [(0.0f32, 4096i16, 0i16), (10.0, 8192, 4096)] {
            keys.extend(cat(&[f32b(t), u32b(settings + body.len() as u32), u32b(0)]));
            body.extend(cat(&[
                hs(&[sc, sc, sc]),
                hs(&[0, 0, 0, 4096]),
                hs(&[0, 0, 0, 16384]),
                hs(&[tr, 0, 0]),
            ]));
        }
        out.extend(keys);
        out.extend(body);
        let b = parse_bank(&out, 0).expect("bank");
        assert_eq!(b.skipped, 0);
        let k = &b.sequences[0].tracks[0].keys;
        assert_eq!(k[0].scale, Some([1.0, 1.0, 1.0]));
        assert_eq!(k[1].scale, Some([2.0, 2.0, 2.0]));
        assert_eq!(k[1].quat, Some([0.0, 0.0, 0.0, 1.0]));
        assert_eq!(k[1].trans, Some([1.0, 0.0, 0.0]));
        assert!(!is_static(&b.sequences[0]));
    }

    #[test]
    fn truncated_data_gives_none() {
        let data = bank();
        assert!(parse_bank(&data[..20], 0).is_none());
        assert!(parse_actor(&data[..40], 0).is_none());
    }
}
