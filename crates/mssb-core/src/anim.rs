//! Port of zzzzdat/anim.py.
//!
//! Nintendo CharPipeline (C3) animation banks and skin files.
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
//! interpolationType packs two 3-bit fields: bits 5-7 for the quaternion,
//! bits 0-2 for the vector (0 = step, otherwise curve; the game uses hermite
//! tangents which are approximated here by linear / slerp interpolation).
//!
//! **Skin** (`sHdr`, the section with u16 counts at its start):
//!
//! ```text
//!     0x00 u16 numSk1 u16 numSk2 u16 numSkAcc u8 posNrmShift pad
//!     0x08 ptr sk1List ptr sk2List ptr skAccList ptr bzeroBase u32 bzeroSize ...
//!     SK1List (0x40): Mtx34, ptr vertSrc, ptr vertDst, u16 boneIndex, u16 count, u8 srcOffset
//!     SK2List (0x74): Mtx34 x2, ptr vertSrc, ptr weights, ptr vertDst, u16 bone0, u16 bone1, u16 count, u8 srcOffset
//!     SKAccList (0x44): Mtx34, ptr vertSrc, ptr vertIndices, ptr vertDst, ptr weights, u16 boneIndex, u16 count
//! ```
//!
//! `vertDst` is a byte offset into the skinned mesh's interleaved position +
//! normal array (6 x s16 per vertex). Source vertices equal the rest pose, so
//! this is ordinary inverse-bind skinning. `boneIndex` counts bones in pre-order
//! traversal of the actor's tree (the order ACTGet fills its bone array).

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::hash::Hash;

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

/// A dict that keeps insertion order, as Python's `dict` does. Order matters
/// where a loop over the dict picks the first of several equal values.
#[derive(Debug, Clone)]
pub struct OrderedMap<K, V> {
    items: Vec<(K, V)>,
    index: HashMap<K, usize>,
}

impl<K: PartialEq, V: PartialEq> PartialEq for OrderedMap<K, V> {
    fn eq(&self, other: &Self) -> bool {
        self.items == other.items
    }
}

impl<K, V> Default for OrderedMap<K, V> {
    fn default() -> Self {
        OrderedMap {
            items: Vec::new(),
            index: HashMap::new(),
        }
    }
}

impl<K: Hash + Eq + Clone, V> OrderedMap<K, V> {
    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn get(&self, k: &K) -> Option<&V> {
        self.index
            .get(k)
            .and_then(|&i| self.items.get(i))
            .map(|(_, v)| v)
    }

    pub fn contains_key(&self, k: &K) -> bool {
        self.index.contains_key(k)
    }

    /// Keys and values in insertion order.
    pub fn iter(&self) -> impl Iterator<Item = (&K, &V)> {
        self.items.iter().map(|(k, v)| (k, v))
    }

    pub fn keys(&self) -> impl Iterator<Item = &K> {
        self.items.iter().map(|(k, _)| k)
    }

    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut V> {
        self.items.iter_mut().map(|(_, v)| v)
    }

    /// `d[k] = v`: replaces the value in place when the key exists, keeps its position.
    pub fn insert(&mut self, k: K, v: V) {
        match self.index.get(&k) {
            Some(&i) => {
                if let Some(slot) = self.items.get_mut(i) {
                    slot.1 = v;
                }
            }
            None => {
                self.index.insert(k.clone(), self.items.len());
                self.items.push((k, v));
            }
        }
    }

    /// `d.setdefault(k, V::default())`, returning the value to change.
    pub fn entry_or_default(&mut self, k: K) -> Option<&mut V>
    where
        V: Default,
    {
        let i = match self.index.get(&k) {
            Some(&i) => i,
            None => {
                let i = self.items.len();
                self.index.insert(k.clone(), i);
                self.items.push((k, V::default()));
                i
            }
        };
        self.items.get_mut(i).map(|(_, v)| v)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Key {
    /// frames
    pub time: f64,
    pub quat: Option<[f64; 4]>,
    pub trans: Option<[f64; 3]>,
    pub scale: Option<[f64; 3]>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Track {
    /// bone id (ANIMTrack.trackID)
    pub bone: u16,
    pub keys: Vec<Key>,
    pub duration: f64,
    pub quat_step: bool,
    pub trans_step: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Sequence {
    pub name: String,
    pub tracks: Vec<Track>,
}

impl Sequence {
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

/// `N` big-endian s16 values at `off` (`struct.unpack_from(">Nh")`).
fn i16s<const N: usize>(data: &[u8], off: usize) -> Option<[i16; N]> {
    let mut out = [0i16; N];
    for (i, v) in out.iter_mut().enumerate() {
        *v = i16_at(data, off + 2 * i)?;
    }
    Some(out)
}

/// `N` big-endian f32 values at `off`, widened to f64 (`struct.unpack_from(">Nf")`).
fn f32s<const N: usize>(data: &[u8], off: usize) -> Option<[f64; N]> {
    let mut out = [0.0f64; N];
    for (i, v) in out.iter_mut().enumerate() {
        *v = f64::from(f32_at(data, off + 4 * i)?);
    }
    Some(out)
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
            if aty & !0x2B != 0 || !(has_q || has_t || has_s) {
                skipped += 1;
                continue;
            }
            let frac = f64::from(1u32 << (q & 0xF));
            let mut keys = Vec::new();
            for k in 0..total {
                let ko = base + pkf + k * 12;
                if ko + 12 > data.len() {
                    break;
                }
                let kt = f32_at(data, ko)?;
                let pset = u32_at(data, ko + 4)? as usize;
                let mut so = base + pset;
                let need = if has_s { 6 } else { 0 }
                    + if aty & 0x20 != 0 { 8 } else { 0 }
                    + if has_q { 8 } else { 0 }
                    + if has_t { 6 } else { 0 };
                if so + need > data.len() {
                    break;
                }
                let mut quat = None;
                let mut trans = None;
                let mut scale = None;
                if has_s {
                    let [x, y, z] = i16s::<3>(data, so)?;
                    scale = Some([
                        f64::from(x) / frac,
                        f64::from(y) / frac,
                        f64::from(z) / frac,
                    ]);
                    so += 6;
                }
                if aty & 0x20 != 0 {
                    so += 8;
                }
                if has_q {
                    let [x, y, z, w] = i16s::<4>(data, so)?;
                    quat = Some([
                        f64::from(x) / QUAT_SCALE,
                        f64::from(y) / QUAT_SCALE,
                        f64::from(z) / QUAT_SCALE,
                        f64::from(w) / QUAT_SCALE,
                    ]);
                    so += 8;
                }
                if has_t {
                    let [x, y, z] = i16s::<3>(data, so)?;
                    trans = Some([
                        f64::from(x) / frac,
                        f64::from(y) / frac,
                        f64::from(z) / frac,
                    ]);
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
                    quat_step: (ity >> 5) == 0,
                    trans_step: (ity & 7) == 0,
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

// ------------------------------------------------------------------ skin --

/// Per-vertex bone weights of a skin section.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Skin {
    /// vertex -> [(bone array index, weight)], vertices in the order the lists first name them
    pub weights: OrderedMap<usize, Vec<(u16, f64)>>,
    pub vertex_count: usize,
}

pub fn is_skin(data: &[u8], base: usize) -> bool {
    if base + 0x24 > data.len() {
        return false;
    }
    let (Some(n1), Some(n2), Some(na), Some(shift), Some(p1)) = (
        u16_at(data, base),
        u16_at(data, base + 2),
        u16_at(data, base + 4),
        u8_at(data, base + 6),
        u32_at(data, base + 8),
    ) else {
        return false;
    };
    let total = u32::from(n1) + u32::from(n2) + u32::from(na);
    p1 == 0x24 && shift <= 16 && total > 0 && total < 4096
}

/// The skin at `base`, or None. A section that has the skin's magic but none of
/// its tables (the hand packs carry one) gives None rather than a panic.
pub fn parse_skin(data: &[u8], base: usize) -> Option<Skin> {
    if !is_skin(data, base) {
        return None;
    }
    parse_skin_tables(data, base)
}

/// Bytes at `off`, clipped to the data the way a Python slice is.
fn clip(data: &[u8], off: usize, n: usize) -> &[u8] {
    let start = off.min(data.len());
    let end = off.saturating_add(n).min(data.len());
    data.get(start..end).unwrap_or(&[])
}

fn add_weight(sk: &mut Skin, v: usize, bone: u16, w: f64) {
    if w > 0.0 {
        if let Some(list) = sk.weights.entry_or_default(v) {
            list.push((bone, w));
        }
        sk.vertex_count = sk.vertex_count.max(v + 1);
    }
}

/// Merge the weights of each vertex by bone, keep the four largest and make them sum to 1.
fn normalise(lst: &[(u16, f64)]) -> Vec<(u16, f64)> {
    let mut merged: Vec<(u16, f64)> = Vec::new();
    for &(b, w) in lst {
        match merged.iter_mut().find(|(mb, _)| *mb == b) {
            Some(e) => e.1 += w,
            None => merged.push((b, 0.0 + w)),
        }
    }
    let tot = py_sum(merged.iter().map(|m| m.1));
    let tot = if tot == 0.0 { 1.0 } else { tot };
    let mut out: Vec<(u16, f64)> = merged.into_iter().map(|(b, w)| (b, w / tot)).collect();
    out.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(Ordering::Equal));
    out.truncate(4);
    out
}

fn parse_skin_tables(data: &[u8], base: usize) -> Option<Skin> {
    let n1 = u16_at(data, base)? as usize;
    let n2 = u16_at(data, base + 2)? as usize;
    let na = u16_at(data, base + 4)? as usize;
    let p1 = u32_at(data, base + 8)? as usize;
    let p2 = u32_at(data, base + 12)? as usize;
    let pa = u32_at(data, base + 16)? as usize;
    let mut sk = Skin::default();

    for i in 0..n1 {
        let rec = base + p1 + i * 0x40 + 0x30;
        let dst = u32_at(data, rec + 4)? as usize;
        let bone = u16_at(data, rec + 8)?;
        let cnt = u16_at(data, rec + 10)? as usize;
        for k in 0..cnt {
            add_weight(&mut sk, dst / 12 + k, bone, 1.0);
        }
    }
    for i in 0..n2 {
        let rec = base + p2 + i * 0x74 + 0x60;
        let pw = u32_at(data, rec + 4)? as usize;
        let dst = u32_at(data, rec + 8)? as usize;
        let b0 = u16_at(data, rec + 12)?;
        let b1 = u16_at(data, rec + 14)?;
        let cnt = u16_at(data, rec + 16)? as usize;
        let ws = clip(data, base + pw, cnt);
        for k in 0..cnt {
            let w = match ws.get(k) {
                Some(&b) => f64::from(b) / 255.0,
                None => 0.5,
            };
            add_weight(&mut sk, dst / 12 + k, b0, w);
            add_weight(&mut sk, dst / 12 + k, b1, 1.0 - w);
        }
    }
    for i in 0..na {
        let rec = base + pa + i * 0x44 + 0x30;
        let pidx = u32_at(data, rec + 4)? as usize;
        let pw = u32_at(data, rec + 12)? as usize;
        let bone = u16_at(data, rec + 16)?;
        let cnt = u16_at(data, rec + 18)? as usize;
        // struct.unpack_from(">{cnt}H") needs all of its bytes inside the data
        let at = base + pidx;
        if at > data.len() || 2 * cnt > data.len() - at {
            return None;
        }
        let ws = clip(data, base + pw, cnt);
        for k in 0..cnt {
            let v = u16_at(data, at + 2 * k)? as usize;
            let w = match ws.get(k) {
                Some(&b) => f64::from(b) / 255.0,
                None => 0.0,
            };
            add_weight(&mut sk, v, bone, w);
        }
    }
    for lst in sk.weights.values_mut() {
        *lst = normalise(lst);
    }
    Some(sk)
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

/// `sk.weights` with the vertices the skin lists leave uncovered filled in
/// from their nearest covered neighbour.
///
/// The lists tile the body's vertices in runs, but the runs do not quite meet:
/// one to three vertices fall between each pair (Peach: 20 of the 912 she
/// draws). Binding those to bone 0 instead - the root - leaves them right in
/// the bind pose and then tears them away from the body the moment an
/// animation moves it, which is where the spikes came from. Each one sits
/// within a few hundredths of the model's height of a vertex the run beside it
/// covers, and inherits that vertex's bones.
pub fn fill_weight_gaps(sk: &Skin, positions: &[[f64; 3]]) -> OrderedMap<usize, Vec<(u16, f64)>> {
    let mut out = sk.weights.clone();
    if sk.weights.is_empty() || positions.is_empty() {
        return out;
    }
    let covered: Vec<(usize, [f64; 3])> = sk
        .weights
        .keys()
        .filter_map(|&v| positions.get(v).map(|p| (v, *p)))
        .collect();
    if covered.is_empty() {
        return out;
    }
    for (v, p) in positions.iter().enumerate() {
        if out.contains_key(&v) {
            continue;
        }
        // the first covered vertex with the least squared distance, as Python's min()
        let mut best: Option<(usize, f64)> = None;
        for (cv, c) in &covered {
            let d = py_sum((0..3).map(|k| (p[k] - c[k]).powf(2.0)));
            if best.is_none_or(|(_, bd)| d < bd) {
                best = Some((*cv, d));
            }
        }
        if let Some((cv, _)) = best {
            if let Some(list) = sk.weights.get(&cv) {
                out.insert(v, list.clone());
            }
        }
    }
    out
}

// ------------------------------------------------- TODO(port): move to c3.rs --
// The C3 actor pieces that anim.py uses (Bone, is_actor, _cstr, ACT_VERSION)
// and parse_actor, which the actor check needs. Ported from zzzzdat/c3.py
// unchanged; c3.rs should take these over.

pub const ACT_VERSION: u32 = 0x007B7960;

/// 4x4 matrix, rows first, as c3.py's lists of lists.
pub type Mat4 = [[f64; 4]; 4];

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
}

/// NUL-terminated name at `off`, at most 128 bytes. Bytes that are not ASCII
/// become U+FFFD, one per byte.
// TODO(port): needs a cp932 decoder (encoding_rs) for the Shift-JIS names that
// c3.py decodes. Until then a non-ASCII name differs from Python.
pub fn cstr(data: &[u8], off: usize) -> String {
    const LIMIT: usize = 128;
    let start = off.min(data.len());
    let stop = off.saturating_add(LIMIT).min(data.len());
    let window = data.get(start..stop).unwrap_or(&[]);
    let raw = match window.iter().position(|&b| b == 0) {
        Some(i) => &window[..i],
        None => window,
    };
    raw.iter()
        .map(|&b| if b < 0x80 { char::from(b) } else { '\u{FFFD}' })
        .collect()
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

fn compute_world(bones: &mut [Bone]) {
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

    /// Three bones: root 0 at origin, child 1 translated (0, 1, 0), child 2 of 1 at (0, 1, 0).
    fn actor() -> Vec<u8> {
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
        assert!(!tr(1).quat_step && !tr(0).trans_step);
        assert_eq!(b.sequences[0].duration(), 10.0);
    }

    #[test]
    fn actor_tree_order() {
        let data = actor();
        let bones = parse_actor(&data, 0).expect("actor");
        let ids: Vec<u16> = bone_order(&bones).iter().map(|b| b.id).collect();
        assert_eq!(ids, vec![0, 1, 2]);
        assert_eq!(bones[2].world.expect("world")[1][3], 2.0);
    }

    #[test]
    fn fill_weight_gaps_inherits_from_the_nearest_covered_vertex() {
        let mut sk = Skin::default();
        sk.weights.insert(0, vec![(3, 1.0)]);
        sk.weights.insert(3, vec![(7, 0.5), (8, 0.5)]);
        let positions = [
            [0.0, 0.0, 0.0],
            [0.1, 0.0, 0.0],
            [9.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
        ];
        let out = fill_weight_gaps(&sk, &positions);
        assert_eq!(out.get(&0), Some(&vec![(3, 1.0)]));
        assert_eq!(out.get(&3), Some(&vec![(7, 0.5), (8, 0.5)]));
        assert_eq!(out.get(&1), Some(&vec![(3, 1.0)]));
        assert_eq!(out.get(&2), Some(&vec![(7, 0.5), (8, 0.5)]));
        assert!(fill_weight_gaps(&Skin::default(), &positions).is_empty());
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
            quat_step: false,
            trans_step: false,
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
        assert!(parse_skin(&data, 0).is_none());
    }
}
