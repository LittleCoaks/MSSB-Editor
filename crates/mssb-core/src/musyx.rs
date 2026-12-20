//! Port of zzzzdat/musyx.py.
//!
//! MusyX sound groups (Factor 5's audio engine, which this game uses).
//!
//! The 48 files in the DOL table at 0x800EF508 are MusyX *group files*: one
//! sound-effect group each (plus one instrument bank for sequenced music),
//! bundling the four MusyX resources the engine's `sndPushGroup` takes:
//!
//! ```text
//!     0x00  u32 projOff, u32 projSize      project: GROUP_DATA + id lists + FX table
//!     0x08  u32 sdirOff, u32 sdirSize      sample directory
//!     0x10  u32 poolOff, u32 poolSize      macros / curves / keymaps / layers
//!     0x18  u32 sampOff, u32 sampSize      DSP-ADPCM sample data
//! ```
//!
//! Structures (big-endian, from the decomp's musyx_priv.h):
//!
//! * GROUP_DATA: u32 nextOff, u16 id, u16 type (0 song, 1 sfx), u32 macroOff,
//!   sampleOff, curveOff, keymapOff, layerOff, then u32 tableOff for sfx groups.
//!   The offsets point at 0xFFFF-terminated u16 id lists; the FX table is
//!   u16 count, pad, then 10-byte entries: u16 sfxId, u16 macroId, u8 defKey?,
//!   u8 defVel?, u8 priority, u8 maxVoices, u8 key, u8 pan.
//! * SDIR_DATA (0x20): u16 id, u16 refCnt, u32 offset (into samp), u32 addr,
//!   u32 info (base note << 24 | sample rate), u32 length (samples), u32 loop
//!   start, u32 loop length, u32 adpcmOff (into sdir). Terminated by id 0xFFFF.
//!   ADPCM block (0x28): u16 bytesPerFrame, u8 predScale, u8 loopPredScale,
//!   s16 loopHist2, s16 loopHist1, s16 coef[16].
//! * POOL_DATA: u32 macroOff, curveOff, keymapOff, layerOff; each a list of
//!   MEM_DATA {u32 nextOff (0xFFFFFFFF ends), u16 id, u16 pad, data}. A macro's
//!   data is 8-byte steps; the low 7 bits of the first word are the opcode and
//!   opcode 0x10 (START_SAMPLE) carries the sample id in bits 8..23.
//!
//! Sounds are therefore reached as sfx id -> macro -> sample(s); samples decode
//! with the ordinary DSP-ADPCM decoder.
//!
//! Differences from the Python, all for bad input: where Python raises (a read
//! past the end of the data), these functions return `Err`. Where Python
//! returns `None`, they return `Ok(None)` or `None`.
//!
//! The Python builds a set of macro ids for each keymap and iterates it, so a
//! keymap's samples come out in CPython's set order. `set_order` reproduces
//! that order.

use std::collections::{BTreeMap, HashMap, HashSet};

use anyhow::{anyhow, bail, Result};
use serde::Serialize;

use crate::dsp;

pub const OP_START_SAMPLE: u32 = 0x10;
/// Spawns another macro; followed for sample discovery.
pub const OP_PLAY_MACRO: u32 = 0x0D;

/// One sample of the group's sample directory.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Sample {
    pub id: u16,
    /// into the samp section
    pub offset: u32,
    pub rate: u32,
    pub base_note: u8,
    /// samples
    pub count: u32,
    pub loop_start: u32,
    pub loop_length: u32,
    pub pred_scale: u8,
    pub coefs: [i16; 16],
}

impl Sample {
    pub fn seconds(&self) -> f64 {
        if self.rate == 0 {
            0.0
        } else {
            self.count as f64 / self.rate as f64
        }
    }

    /// Bytes of ADPCM data (14 samples per 8-byte frame, rounded up).
    pub fn byte_length(&self) -> u64 {
        u64::from(self.count).div_ceil(14) * 8
    }
}

/// One sound effect: an FX table entry and the samples its macro plays.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Sfx {
    pub id: u16,
    #[serde(rename = "macro")]
    pub macro_id: u16,
    pub priority: u8,
    pub max_voices: u8,
    pub key: u8,
    pub pan: u8,
    /// sample ids the macro plays
    pub samples: Vec<u16>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Group {
    pub id: u16,
    /// 0 song (instrument bank), 1 sound effects
    #[serde(rename = "type")]
    pub typ: u16,
    pub samples: Vec<Sample>,
    pub sfx: Vec<Sfx>,
    /// macro id -> sample ids
    pub macros: BTreeMap<u16, Vec<u16>>,
    /// offset of the samp section
    pub samp_off: u32,
}

impl Group {
    pub fn kind(&self) -> &'static str {
        if self.typ == 1 {
            "sound effects"
        } else {
            "instrument bank"
        }
    }

    pub fn sample(&self, sid: u16) -> Option<&Sample> {
        self.samples.iter().find(|s| s.id == sid)
    }
}

/// Reads `N` bytes at `pos`, or an error when they run past the data.
pub(crate) fn bytes_at<const N: usize>(data: &[u8], pos: usize) -> Result<[u8; N]> {
    let end = pos
        .checked_add(N)
        .ok_or_else(|| anyhow!("read at {pos:#x} past the end of the data"))?;
    let s = data
        .get(pos..end)
        .ok_or_else(|| anyhow!("read of {N} bytes at {pos:#x} past the end of the data"))?;
    let mut out = [0u8; N];
    out.copy_from_slice(s);
    Ok(out)
}

pub(crate) fn u16_at(data: &[u8], pos: usize) -> Result<u16> {
    Ok(u16::from_be_bytes(bytes_at(data, pos)?))
}

pub(crate) fn u32_at(data: &[u8], pos: usize) -> Result<u32> {
    Ok(u32::from_be_bytes(bytes_at(data, pos)?))
}

/// The four (offset, size) pairs of a group file, when the layout holds:
/// the project starts at 0x20, the sections follow one another, and the
/// last one ends at the end of the file.
pub fn sections(data: &[u8]) -> Option<[(u32, u32); 4]> {
    if data.len() < 0x20 {
        return None;
    }
    let mut v = [0u32; 8];
    for (i, x) in v.iter_mut().enumerate() {
        *x = u32::from_be_bytes([
            data[i * 4],
            data[i * 4 + 1],
            data[i * 4 + 2],
            data[i * 4 + 3],
        ]);
    }
    let pairs = [(v[0], v[1]), (v[2], v[3]), (v[4], v[5]), (v[6], v[7])];
    if pairs[0].0 != 0x20 || pairs[..3].iter().any(|&(_, s)| s == 0) {
        return None;
    }
    for i in 0..3 {
        if u64::from(pairs[i].0) + u64::from(pairs[i].1) > u64::from(pairs[i + 1].0) {
            return None;
        }
    }
    if u64::from(pairs[3].0) + u64::from(pairs[3].1) != data.len() as u64 {
        return None;
    }
    Some(pairs)
}

/// True when the data is a MusyX group: a valid layout and a project whose
/// type is 0 (song) or 1 (sfx) and whose next-link fits in its size.
pub fn is_group(data: &[u8]) -> Result<bool> {
    let Some(p) = sections(data) else {
        return Ok(false);
    };
    let h = bytes_at::<8>(data, p[0].0 as usize)?;
    let nxt = u32::from_be_bytes([h[0], h[1], h[2], h[3]]);
    let typ = u16::from_be_bytes([h[6], h[7]]);
    Ok((typ == 0 || typ == 1) && nxt <= p[0].1)
}

/// The macro, layer and keymap tables a group's samples are reached through.
struct Pool<'a> {
    data: &'a [u8],
    macros: BTreeMap<u16, Vec<u16>>,
    spawns: HashMap<u16, Vec<u16>>,
    /// id -> (data start, data end), absolute offsets
    layers: HashMap<u16, (usize, usize)>,
    keymaps: HashMap<u16, (usize, usize)>,
}

impl Pool<'_> {
    /// Every sample an sfx object plays: a macro (following the macros it
    /// spawns), a layer (id | 0x8000: its macros over every key range) or a
    /// keymap (id | 0x4000: one macro per key).
    fn samples_of(&self, mid: u16, seen: &mut HashSet<u16>) -> Result<Vec<u16>> {
        if !seen.insert(mid) {
            return Ok(Vec::new());
        }
        let mut out: Vec<u16> = Vec::new();
        if mid & 0x8000 != 0 && self.layers.contains_key(&mid) {
            let (a, b) = self.layers[&mid];
            let num = if a + 4 <= b { u32_at(self.data, a)? } else { 0 };
            let avail = (b as i64 - a as i64 - 4).div_euclid(12);
            let count = i64::from(num).min(avail).max(0) as usize;
            let mut ms = Vec::with_capacity(count);
            for i in 0..count {
                ms.push(u16_at(self.data, a + 4 + i * 12)?);
            }
            self.add_samples(&ms, &mut out, seen)?;
        } else if mid & 0x4000 != 0 && self.keymaps.contains_key(&mid) {
            let (a, b) = self.keymaps[&mid];
            let n = (b as i64 - a as i64).div_euclid(8).max(0) as usize;
            let mut keys = Vec::with_capacity(n);
            for k in 0..n {
                keys.push(u32::from(u16_at(self.data, a + k * 8)?));
            }
            let ms: Vec<u16> = set_order(&keys, 0xFFFF)
                .into_iter()
                .map(|k| k as u16)
                .collect();
            self.add_samples(&ms, &mut out, seen)?;
        } else {
            out.extend(self.macros.get(&mid).into_iter().flatten().copied());
            let sub = self.spawns.get(&mid).cloned().unwrap_or_default();
            self.add_samples(&sub, &mut out, seen)?;
        }
        Ok(out)
    }

    /// The Python `add`: the samples of each macro in turn, without repeats.
    fn add_samples(&self, ms: &[u16], out: &mut Vec<u16>, seen: &mut HashSet<u16>) -> Result<()> {
        for &m in ms {
            for sid in self.samples_of(m, seen)? {
                if !out.contains(&sid) {
                    out.push(sid);
                }
            }
        }
        Ok(())
    }
}

/// `MEM_DATA` chain at pool + off: id -> (data start, data end), absolute.
fn mem_list(data: &[u8], lo: usize, ls: usize, off: u32) -> Result<HashMap<u16, (usize, usize)>> {
    let mut out = HashMap::new();
    if off == 0 {
        return Ok(out);
    }
    let mut pos = lo + off as usize;
    while pos + 8 <= lo + ls {
        let nxt = u32_at(data, pos)?;
        let mid = u16_at(data, pos + 4)?;
        if nxt == 0xFFFF_FFFF {
            break;
        }
        out.insert(mid, (pos + 8, (pos + nxt as usize).min(lo + ls)));
        if nxt == 0 {
            break;
        }
        pos += nxt as usize;
    }
    Ok(out)
}

/// Parse a MusyX group. `Ok(None)` when the data is not a group.
pub fn parse_group(data: &[u8]) -> Result<Option<Group>> {
    let Some(p) = sections(data) else {
        return Ok(None);
    };
    if !is_group(data)? {
        return Ok(None);
    }
    let [(po, ps), (so, ss), (lo, ls), (mo, _ms)] = p;
    let (po, ps) = (po as usize, ps as usize);
    let (so, ss) = (so as usize, ss as usize);
    let (lo, ls) = (lo as usize, ls as usize);
    let hdr = bytes_at::<28>(data, po)?;
    let gid = u16::from_be_bytes([hdr[4], hdr[5]]);
    let typ = u16::from_be_bytes([hdr[6], hdr[7]]);

    // sample directory
    let mut samples = Vec::new();
    let mut pos = so;
    while pos + 0x20 <= so + ss {
        let r = bytes_at::<0x20>(data, pos)?;
        let be32 = |o: usize| u32::from_be_bytes([r[o], r[o + 1], r[o + 2], r[o + 3]]);
        let sid = u16::from_be_bytes([r[0], r[1]]);
        let off = be32(4);
        let info = be32(12);
        let ln = be32(16);
        let lst = be32(20);
        let lln = be32(24);
        let adp = be32(28);
        if sid == 0xFFFF {
            break;
        }
        let mut pred_scale = 0u8;
        let mut coefs = [0i16; 16];
        if so as u64 + adp as u64 + 0x28 <= so as u64 + ss as u64 {
            let at = so + adp as usize;
            pred_scale = bytes_at::<8>(data, at)?[2];
            let c = bytes_at::<32>(data, at + 8)?;
            for (i, v) in coefs.iter_mut().enumerate() {
                *v = i16::from_be_bytes([c[i * 2], c[i * 2 + 1]]);
            }
        }
        samples.push(Sample {
            id: sid,
            offset: off,
            rate: info & 0x00FF_FFFF,
            base_note: (info >> 24) as u8,
            count: ln,
            loop_start: lst,
            loop_length: lln,
            pred_scale,
            coefs,
        });
        pos += 0x20;
    }

    // pool macros -> sample ids
    let mut pool = Pool {
        data,
        macros: BTreeMap::new(),
        spawns: HashMap::new(),
        layers: HashMap::new(),
        keymaps: HashMap::new(),
    };
    if ls >= 16 {
        let h = bytes_at::<16>(data, lo)?;
        let word = |o: usize| u32::from_be_bytes([h[o], h[o + 1], h[o + 2], h[o + 3]]);
        let (macro_off, keymap_off, layer_off) = (word(0), word(8), word(12));
        let macros = mem_list(data, lo, ls, macro_off)?;
        pool.keymaps = mem_list(data, lo, ls, keymap_off)?;
        pool.layers = mem_list(data, lo, ls, layer_off)?;
        for (&mid, &(a, end)) in &macros {
            let mut ids: Vec<u16> = Vec::new();
            let mut sub: Vec<u16> = Vec::new();
            let mut q = a;
            while q + 8 <= end {
                let w0 = u32_at(data, q)?;
                let op = w0 & 0x7F;
                if op == OP_START_SAMPLE {
                    let sid = ((w0 >> 8) & 0xFFFF) as u16;
                    if !ids.contains(&sid) {
                        ids.push(sid);
                    }
                } else if op == OP_PLAY_MACRO {
                    sub.push(((w0 >> 8) & 0xFFFF) as u16);
                }
                q += 8;
            }
            pool.macros.insert(mid, ids);
            pool.spawns.insert(mid, sub);
        }
    }

    // fx table
    let mut sfx = Vec::new();
    if typ == 1 {
        let tab = u32_at(data, po + 0x1C)? as usize;
        let t = po + tab;
        if t + 4 <= po + ps {
            let n = u16_at(data, t)?;
            for i in 0..usize::from(n) {
                let q = t + 4 + i * 10;
                if q + 10 > po + ps {
                    break;
                }
                let r = bytes_at::<10>(data, q)?;
                let fid = u16::from_be_bytes([r[0], r[1]]);
                let mid = u16::from_be_bytes([r[2], r[3]]);
                let samples = pool.samples_of(mid, &mut HashSet::new())?;
                sfx.push(Sfx {
                    id: fid,
                    macro_id: mid,
                    priority: r[6],
                    max_voices: r[7],
                    key: r[8],
                    pan: r[9],
                    samples,
                });
            }
        }
    }
    Ok(Some(Group {
        id: gid,
        typ,
        samples,
        sfx,
        macros: pool.macros,
        samp_off: mo,
    }))
}

/// The DSP header a sample decodes with. The Python computes these as Python
/// ints; they are saturated here. The decoder reads neither field, so the
/// saturation cannot change the output.
pub fn dsp_header(s: &Sample) -> dsp::DspHeader {
    let nibbles = u64::from(s.count) * 16 / 14;
    let loop_end = u64::from(s.loop_start) + u64::from(s.loop_length);
    dsp::DspHeader {
        sample_count: s.count,
        nibble_count: u32::try_from(nibbles).unwrap_or(u32::MAX),
        sample_rate: s.rate,
        loop_flag: u16::from(s.loop_length != 0),
        format: 0,
        loop_start: s.loop_start,
        loop_end: u32::try_from(loop_end).unwrap_or(u32::MAX),
        coefs: s.coefs,
        pred_scale: u16::from(s.pred_scale),
        hist1: 0,
        hist2: 0,
    }
}

/// `int(max_seconds * rate) if max_seconds else None`. A negative count
/// makes the Python `bytearray` raise, so it is an error here.
pub(crate) fn sample_limit(max_seconds: Option<f64>, rate: u32) -> Result<Option<usize>> {
    let Some(m) = max_seconds else {
        return Ok(None);
    };
    if m == 0.0 {
        return Ok(None);
    }
    let v = (m * f64::from(rate)).trunc();
    if !v.is_finite() {
        bail!("max_seconds {m} does not give a sample count");
    }
    if v < 0.0 {
        bail!("max_seconds {m} gives a negative sample count");
    }
    Ok(Some(v as usize))
}

/// PCM16 mono (little-endian bytes) for one sample.
pub fn decode(data: &[u8], g: &Group, s: &Sample, max_seconds: Option<f64>) -> Result<Vec<u8>> {
    let start = (g.samp_off as usize).saturating_add(s.offset as usize);
    let end = start.saturating_add(s.byte_length() as usize);
    let a = start.min(data.len());
    let b = end.min(data.len()).max(a);
    let limit = sample_limit(max_seconds, s.rate)?;
    dsp::decode(&dsp_header(s), &data[a..b], limit)
}

/// A WAV file of one sample.
pub fn wav(data: &[u8], g: &Group, s: &Sample, max_seconds: Option<f64>) -> Result<Vec<u8>> {
    dsp::wav(&decode(data, g, s, max_seconds)?, s.rate, 1)
}

// ---------------------------------------------------------------- set order --

/// CPython's int set, reduced to what decides iteration order: the table
/// layout, the probe sequence and the resizes. The hash of an int is the int.
#[derive(Clone, Copy, PartialEq)]
enum Slot {
    Empty,
    Dummy,
    Used(u32),
}

struct PySet {
    table: Vec<Slot>,
    fill: usize,
    used: usize,
}

impl PySet {
    const LINEAR_PROBES: usize = 9;

    fn new() -> Self {
        PySet {
            table: vec![Slot::Empty; 8],
            fill: 0,
            used: 0,
        }
    }

    fn mask(&self) -> usize {
        self.table.len() - 1
    }

    /// The slot CPython's probe for `key` stops at: the first empty slot, or
    /// the slot that already holds `key`.
    fn find(&self, key: u32) -> usize {
        let mask = self.mask();
        let mut i = key as usize & mask;
        let mut perturb = key as usize;
        loop {
            let probes = if i + Self::LINEAR_PROBES <= mask {
                Self::LINEAR_PROBES
            } else {
                0
            };
            for (j, slot) in self.table[i..=i + probes].iter().enumerate() {
                match *slot {
                    Slot::Empty => return i + j,
                    Slot::Used(k) if k == key => return i + j,
                    _ => {}
                }
            }
            perturb >>= 5;
            i = (i.wrapping_mul(5).wrapping_add(1).wrapping_add(perturb)) & mask;
        }
    }

    fn add(&mut self, key: u32) {
        let idx = self.find(key);
        if matches!(self.table[idx], Slot::Used(_)) {
            return;
        }
        let mask = self.mask();
        self.table[idx] = Slot::Used(key);
        self.fill += 1;
        self.used += 1;
        if self.fill * 5 >= mask * 3 {
            let minused = if self.used > 50_000 {
                self.used * 2
            } else {
                self.used * 4
            };
            self.resize(minused);
        }
    }

    fn resize(&mut self, minused: usize) {
        let mut newsize = 8;
        while newsize <= minused {
            newsize <<= 1;
        }
        let old = std::mem::replace(&mut self.table, vec![Slot::Empty; newsize]);
        for slot in old {
            if let Slot::Used(k) = slot {
                let idx = self.find(k);
                self.table[idx] = Slot::Used(k);
            }
        }
        self.fill = self.used;
    }

    fn discard(&mut self, key: u32) {
        let idx = self.find(key);
        if self.table[idx] == Slot::Used(key) {
            self.table[idx] = Slot::Dummy;
            self.used -= 1;
        }
    }

    /// The keys in iteration (table) order.
    fn keys(&self) -> Vec<u32> {
        self.table
            .iter()
            .filter_map(|s| match s {
                Slot::Used(k) => Some(*k),
                _ => None,
            })
            .collect()
    }
}

/// The iteration order of Python's `{k for k in keys} - {drop}`.
fn set_order(keys: &[u32], drop: u32) -> Vec<u32> {
    let mut a = PySet::new();
    for &k in keys {
        a.add(k);
    }
    // set_difference: a copy of `a` when it is much bigger than {drop}
    // (len >> 2 > 1), otherwise the keys of `a` added one by one
    if (a.used >> 2) > 1 {
        let mut r = PySet::new();
        let n = a.used;
        if (r.fill + n) * 5 >= r.mask() * 3 {
            r.resize((r.used + n) * 2);
        }
        if r.fill == 0 && r.mask() == a.mask() && a.fill == a.used {
            r.table = a.table.clone();
        } else {
            for k in a.keys() {
                let idx = r.find(k);
                r.table[idx] = Slot::Used(k);
            }
        }
        r.fill = n;
        r.used = n;
        r.discard(drop);
        r.keys()
    } else {
        let mut r = PySet::new();
        for k in a.keys() {
            if k != drop {
                r.add(k);
            }
        }
        r.keys()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A minimal sfx group (as the Python test builds it): one macro per
    /// sample, one sfx per macro. Samples are small ints that the encoder
    /// keeps as they are (predictor 0, scale 0 frames).
    pub(crate) fn synthetic_group(samples_pcm: &[Vec<i64>]) -> Vec<u8> {
        let mut coefs = [0i16; 16];
        coefs[0] = 2048;
        coefs[1] = -1024;
        let n = samples_pcm.len();
        let mut samp: Vec<u8> = Vec::new();
        let mut sdir: Vec<u8> = Vec::new();
        let mut adp: Vec<u8> = Vec::new();
        let adp_base = n * 0x20 + 4;
        for (i, pcm) in samples_pcm.iter().enumerate() {
            let frames = encode(pcm);
            let off = samp.len();
            samp.extend_from_slice(&frames);
            while !samp.len().is_multiple_of(32) {
                samp.push(0);
            }
            sdir.extend_from_slice(&(0x100 + i as u16).to_be_bytes());
            sdir.extend_from_slice(&0u16.to_be_bytes());
            sdir.extend_from_slice(&(off as u32).to_be_bytes());
            sdir.extend_from_slice(&0u32.to_be_bytes());
            sdir.extend_from_slice(&((60u32 << 24) | 32000).to_be_bytes());
            sdir.extend_from_slice(&(pcm.len() as u32).to_be_bytes());
            sdir.extend_from_slice(&0u32.to_be_bytes());
            sdir.extend_from_slice(&0u32.to_be_bytes());
            sdir.extend_from_slice(&((adp_base + i * 0x28) as u32).to_be_bytes());
            adp.extend_from_slice(&8u16.to_be_bytes());
            adp.push(frames[0]);
            adp.push(0);
            adp.extend_from_slice(&0i16.to_be_bytes());
            adp.extend_from_slice(&0i16.to_be_bytes());
            for c in coefs {
                adp.extend_from_slice(&c.to_be_bytes());
            }
        }
        sdir.extend_from_slice(&[0xFF; 4]);
        sdir.extend_from_slice(&adp);

        // pool: macros
        let mut macros: Vec<u8> = Vec::new();
        for i in 0..n {
            let w0 = ((0x100 + i as u32) << 8) | OP_START_SAMPLE;
            let steps: Vec<u8> = [w0, 0, 0, 0].iter().flat_map(|w| w.to_be_bytes()).collect();
            macros.extend_from_slice(&((8 + steps.len()) as u32).to_be_bytes());
            macros.extend_from_slice(&(0x200 + i as u16).to_be_bytes());
            macros.extend_from_slice(&0u16.to_be_bytes());
            macros.extend_from_slice(&steps);
        }
        macros.extend_from_slice(&[0xFF; 4]);
        let mut pool = Vec::new();
        let end = (16 + macros.len()) as u32;
        for w in [16u32, end, end, end] {
            pool.extend_from_slice(&w.to_be_bytes());
        }
        pool.extend_from_slice(&macros);
        pool.extend_from_slice(&[0xFF; 4]);

        // project: GROUP_DATA + id lists + fx table
        let mut ids_m = Vec::new();
        for i in 0..n {
            ids_m.extend_from_slice(&(0x200 + i as u16).to_be_bytes());
        }
        ids_m.extend_from_slice(&[0xFF; 2]);
        let mut ids_s = Vec::new();
        for i in 0..n {
            ids_s.extend_from_slice(&(0x100 + i as u16).to_be_bytes());
        }
        ids_s.extend_from_slice(&[0xFF; 2]);
        let mut fx = Vec::new();
        fx.extend_from_slice(&(n as u16).to_be_bytes());
        fx.extend_from_slice(&0u16.to_be_bytes());
        for i in 0..n {
            fx.extend_from_slice(&(0x300 + i as u16).to_be_bytes());
            fx.extend_from_slice(&(0x200 + i as u16).to_be_bytes());
            fx.extend_from_slice(&[0, 0, 127, 64, 60, 0]);
        }
        let mac_off = 0x20usize;
        let smp_off = mac_off + ids_m.len();
        let tab_off = smp_off + ids_s.len();
        let mut proj = Vec::new();
        proj.extend_from_slice(&((tab_off + fx.len()) as u32).to_be_bytes());
        proj.extend_from_slice(&7u16.to_be_bytes());
        proj.extend_from_slice(&1u16.to_be_bytes());
        proj.extend_from_slice(&(mac_off as u32).to_be_bytes());
        proj.extend_from_slice(&(smp_off as u32).to_be_bytes());
        for _ in 0..4 {
            proj.extend_from_slice(&(tab_off as u32).to_be_bytes());
        }
        proj.extend_from_slice(&ids_m);
        proj.extend_from_slice(&ids_s);
        proj.extend_from_slice(&fx);

        let align = |x: usize| (x + 31) & !31;
        let proj_off = 0x20usize;
        let sdir_off = align(proj_off + proj.len());
        let pool_off = align(sdir_off + sdir.len());
        let samp_off = align(pool_off + pool.len());
        let mut out = vec![0u8; samp_off + samp.len()];
        let heads = [
            proj_off,
            proj.len(),
            sdir_off,
            sdir.len(),
            pool_off,
            pool.len(),
            samp_off,
            samp.len(),
        ];
        for (i, h) in heads.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&(*h as u32).to_be_bytes());
        }
        out[proj_off..proj_off + proj.len()].copy_from_slice(&proj);
        out[sdir_off..sdir_off + sdir.len()].copy_from_slice(&sdir);
        out[pool_off..pool_off + pool.len()].copy_from_slice(&pool);
        out[samp_off..].copy_from_slice(&samp);
        out
    }

    /// Encode with predictor 0 and scale 0, so residuals are the samples
    /// themselves clipped to 4 bits.
    fn encode(pcm: &[i64]) -> Vec<u8> {
        let mut out = Vec::new();
        for chunk in pcm.chunks(14) {
            let mut c = [0i64; 14];
            c[..chunk.len()].copy_from_slice(chunk);
            out.push(0x00);
            for k in (0..14).step_by(2) {
                let a = (c[k].clamp(-8, 7) & 0xF) as u8;
                let b = (c[k + 1].clamp(-8, 7) & 0xF) as u8;
                out.push((a << 4) | b);
            }
        }
        out
    }

    #[test]
    fn group_parse_and_decode() {
        let data = synthetic_group(&[
            vec![1, 2, 3, 4, 5, 6, 7, -1, -2, -3, -4, -5, -6, -7],
            vec![3; 20],
        ]);
        assert!(is_group(&data).unwrap());
        let g = parse_group(&data).unwrap().unwrap();
        assert_eq!(g.typ, 1);
        assert_eq!(g.id, 7);
        let ids: Vec<u16> = g.samples.iter().map(|s| s.id).collect();
        assert_eq!(ids, vec![0x100, 0x101]);
        assert_eq!(g.samples[1].count, 20);
        let mut want = BTreeMap::new();
        want.insert(0x200, vec![0x100]);
        want.insert(0x201, vec![0x101]);
        assert_eq!(g.macros, want);
        let sfx: Vec<(u16, u16, Vec<u16>)> = g
            .sfx
            .iter()
            .map(|f| (f.id, f.macro_id, f.samples.clone()))
            .collect();
        assert_eq!(
            sfx,
            vec![(0x300, 0x200, vec![0x100]), (0x301, 0x201, vec![0x101])]
        );
        let pcm = decode(&data, &g, &g.samples[1], None).unwrap();
        assert_eq!(pcm.len(), 40); // 20 samples * 2 bytes
        let w = wav(&data, &g, &g.samples[0], None).unwrap();
        assert_eq!(&w[..4], b"RIFF");
        assert_eq!(w.len(), 44 + 28);
        // not a group: a plain container header must not match
        let mut plain = vec![0u8; 0x100];
        for (i, v) in [0x20u32, 0, 0x40, 0, 0x80, 0, 0xC0, 0].iter().enumerate() {
            plain[i * 4..i * 4 + 4].copy_from_slice(&v.to_be_bytes());
        }
        assert!(!is_group(&plain).unwrap());
    }

    #[test]
    fn short_data_is_not_a_group() {
        assert!(sections(&[0u8; 8]).is_none());
        assert!(parse_group(&[0u8; 8]).unwrap().is_none());
    }

    #[test]
    fn decode_reads_nothing_past_the_end() {
        let data = synthetic_group(&[vec![1; 14]]);
        let mut g = parse_group(&data).unwrap().unwrap();
        g.samp_off = data.len() as u32 + 100;
        assert!(decode(&data, &g, &g.samples[0], None).unwrap().is_empty());
    }

    #[test]
    fn max_seconds_limits_the_sample_count() {
        let data = synthetic_group(&[vec![2; 100]]);
        let g = parse_group(&data).unwrap().unwrap();
        let s = &g.samples[0];
        assert_eq!(decode(&data, &g, s, Some(0.0)).unwrap().len(), 200);
        assert_eq!(decode(&data, &g, s, Some(0.001)).unwrap().len(), 2 * 32);
        assert!(decode(&data, &g, s, Some(-1.0)).is_err());
    }

    #[test]
    fn set_order_matches_cpython() {
        // values from CPython: {x for x in keys} - {0xFFFF}
        assert_eq!(set_order(&[3, 11, 19], 0xFFFF), vec![19, 3, 11]);
        assert_eq!(set_order(&[5, 5, 0xFFFF, 1], 0xFFFF), vec![1, 5]);
        let keys: Vec<u32> = (0..9).map(|k| 0x100 + k * 8).collect();
        assert_eq!(
            set_order(&keys, 0xFFFF),
            vec![256, 288, 312, 320, 264, 296, 272, 304, 280]
        );
    }
}
