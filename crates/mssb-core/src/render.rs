//! Port of zzzzdat/render.py.
//!
//! Render a MusyX song with the instrument bank's own samples.
//!
//! A song's program numbers select entries of the bank's *page* table (PAGE:
//! u16 macro, u8 prio, u8 maxVoices, u8 program): normal pages for melodic
//! channels, drum pages for MIDI channel 10. A page's macro id is one of:
//!
//! * a plain macro: its steps set the pitch (0x18 ADD_KEY adds a signed byte to
//!   the key, 0x19 SET_KEY fixes it) and 0x10 START_SAMPLE names the sample;
//! * a layer (id | 0x8000): LAYER entries {u16 macro, u8 keyLow, u8 keyHigh,
//!   s8 transpose, u8 volume, s16 prioOffset, u8 pan} choose a macro by key;
//! * a keymap (id | 0x4000): 128 KEYMAP entries {u16 macro, s8 transpose,
//!   u8 pan, s16 prioOffset, pad} choose a macro per key (drums).
//!
//! The renderer keeps what the ear needs most: sample choice, key transposition
//! against the sample's base note, sample loops while a note is held, velocity
//! and channel volume, pan, the macro's ADSR envelope (0x0C SET_ADSR names a
//! curve table: little-endian u16 attack ms, decay ms, sustain level / 4096,
//! release ms) and, when the song has one, the MIDISETUP channel setup
//! (initial program, volume, pan per channel, selected by the song id the game
//! starts the song with). A program change naming a program the bank has no
//! page for is ignored, as the sequencer does. Envelopes, vibrato and the other
//! macro commands are ignored, so it is a preview, not the game's mixer.
//!
//! Numbers. The Python mixes in numpy float64 and reads float32 samples, which
//! convert to float64 exactly, so every value here is f64. The numpy steps
//! (`linspace`, `interp`, `mod`, the envelope) are written out in the same
//! order. `powf` and the trig functions come from the platform libm, as numpy
//! and `math` do.

use std::collections::{BTreeMap, HashMap};
use std::f64::consts::PI;

use anyhow::{anyhow, bail, Result};

use crate::dsp;
use crate::musyx::{self, bytes_at, u16_at, u32_at, Group, Sample};
use crate::song::{EventKind, Song, PPQ};

pub const OUT_RATE: u32 = 32000;
/// seconds of fade after a note ends when the macro has no ADSR
pub const RELEASE: f64 = 0.35;
/// attack s, decay s, sustain 0..1, release s
pub const DEFAULT_ADSR: [f64; 4] = [0.0, 0.0, 1.0, RELEASE];

const PPQ64: i64 = PPQ as i64;

/// One sounding sample of a note.
#[derive(Debug, Clone, PartialEq)]
pub struct Voice {
    pub sample: Sample,
    pub key: i64,
    /// 0..1
    pub volume: f64,
    /// 0..127
    pub pan: u8,
    pub adsr: [f64; 4],
}

/// The result of resolving a macro: its sample, the key it plays at, its
/// envelope and whether a SET_KEY pinned the pitch.
pub(crate) struct Found {
    pub sample: Sample,
    pub key: i64,
    pub adsr: [f64; 4],
    pub fixed: bool,
}

/// The instrument bank: a song group (type 0) with its page, macro, curve,
/// keymap and layer tables and its MIDISETUP channel setups.
pub struct Bank {
    pub(crate) data: Vec<u8>,
    pub(crate) group: Group,
    pub id: u16,
    pub typ: u16,
    pub(crate) pages: BTreeMap<u8, u16>,
    pub(crate) drum_pages: BTreeMap<u8, u16>,
    /// id -> (data start, data end)
    pub(crate) macros: HashMap<u16, (usize, usize)>,
    pub(crate) curves: HashMap<u16, [f64; 4]>,
    /// setup id -> the 16 channels' (program, volume, pan, reverb, chorus)
    pub(crate) midisetup: HashMap<u16, [[u8; 5]; 16]>,
    pub(crate) keymaps: HashMap<u16, (usize, usize)>,
    pub(crate) layers: HashMap<u16, (usize, usize)>,
    pub(crate) samples: HashMap<u16, Sample>,
    pcm: HashMap<u16, Vec<f32>>,
}

/// The page table at `off` (relative to the project): program -> macro id.
fn pages_of(data: &[u8], po: usize, ps: usize, off: u32) -> Result<BTreeMap<u8, u16>> {
    let mut out = BTreeMap::new();
    if off == 0 {
        return Ok(out);
    }
    let mut p = po + off as usize;
    while p + 6 <= po + ps {
        let r = bytes_at::<6>(data, p)?;
        let mac = u16::from_be_bytes([r[0], r[1]]);
        let idx = r[4];
        if mac == 0xFFFF {
            break;
        }
        out.insert(idx, mac);
        p += 6;
    }
    Ok(out)
}

/// The Bank's MEM_DATA chain: unlike `musyx::mem_list` it stops at a size
/// under 8 instead of at a zero link.
fn bank_mem_list(
    data: &[u8],
    lo: usize,
    ls: usize,
    off: u32,
) -> Result<HashMap<u16, (usize, usize)>> {
    let mut out = HashMap::new();
    if off == 0 {
        return Ok(out);
    }
    let mut pos = lo + off as usize;
    while pos + 8 <= lo + ls {
        let n = u32_at(data, pos)?;
        let mid = u16_at(data, pos + 4)?;
        if n == 0xFFFF_FFFF || n < 8 {
            break;
        }
        out.insert(mid, (pos + 8, (pos + n as usize).min(lo + ls)));
        pos += n as usize;
    }
    Ok(out)
}

impl Bank {
    /// Read a bank from a MusyX group file. Errors where the Python raises:
    /// the data is not a group, or a table runs past the end of the data.
    pub fn new(data: &[u8]) -> Result<Bank> {
        Bank::read(data, 0)
    }

    /// The bank that songs play with. A match's file has its sound effects first and then a
    /// group for songs, which share the samples and macros.
    pub fn for_songs(data: &[u8]) -> Result<Bank> {
        let Some([(po, ps), ..]) = musyx::sections(data) else {
            bail!("not a MusyX group: the section table does not hold");
        };
        let mut at = 0;
        while at + 8 <= ps {
            let next = u32_at(data, (po + at) as usize)?;
            if next == u32::MAX {
                break;
            }
            if u16_at(data, (po + at) as usize + 6)? == 0 {
                return Bank::read(data, at as usize);
            }
            if next <= at {
                break;
            }
            at = next;
        }
        bail!("this sound file has no instruments for songs")
    }

    /// A channel setup for the bank's songs. In the game's own banks they are all the same.
    pub fn setup(&self) -> Option<u16> {
        self.midisetup.keys().min().copied()
    }

    /// `at` is where the group starts in the project section.
    fn read(data: &[u8], at: usize) -> Result<Bank> {
        let group = musyx::parse_group(data)?;
        let Some(p) = musyx::sections(data) else {
            bail!("not a MusyX group: the section table does not hold");
        };
        let [(po, ps), (_so, _ss), (lo, ls), (_mo, _ms)] = p;
        let (po, ps) = (po as usize, ps as usize);
        let (lo, ls) = (lo as usize, ls as usize);
        let hdr = bytes_at::<28>(data, po + at)?;
        let gid = u16::from_be_bytes([hdr[4], hdr[5]]);
        let typ = u16::from_be_bytes([hdr[6], hdr[7]]);

        // only song groups carry the page tables and the channel setups; an sfx
        // group has its FX table at 0x1C instead
        let (normpage, drumpage, ms) = if typ == 0 && ps >= 0x28 {
            let r = bytes_at::<12>(data, po + at + 0x1C)?;
            let w = |o: usize| u32::from_be_bytes([r[o], r[o + 1], r[o + 2], r[o + 3]]);
            (w(0), w(4), w(8))
        } else {
            (0, 0, 0)
        };
        let pages = pages_of(data, po, ps, normpage)?;
        let drum_pages = pages_of(data, po, ps, drumpage)?;

        let h = bytes_at::<16>(data, lo)?;
        let word = |o: usize| u32::from_be_bytes([h[o], h[o + 1], h[o + 2], h[o + 3]]);
        let (macro_off, curve_off, keymap_off, layer_off) = (word(0), word(4), word(8), word(12));
        let macros = bank_mem_list(data, lo, ls, macro_off)?;
        let mut curves = HashMap::new();
        for (cid, (a, b)) in bank_mem_list(data, lo, ls, curve_off)? {
            if b.saturating_sub(a) >= 8 {
                let c = bytes_at::<8>(data, a)?;
                let le = |o: usize| u16::from_le_bytes([c[o], c[o + 1]]);
                let (at, dt, sl, rt) = (le(0), le(2), le(4), le(6));
                curves.insert(
                    cid,
                    [
                        f64::from(at) / 1000.0,
                        f64::from(dt) / 1000.0,
                        f64::from(sl.min(4096)) / 4096.0,
                        f64::from(rt.max(5)) / 1000.0,
                    ],
                );
            }
        }
        let mut midisetup = HashMap::new();
        if ms != 0 {
            let mut p = po + ms as usize;
            while p + 0x54 <= po + ps {
                let sid = u16_at(data, p)?;
                if sid == 0xFFFF {
                    break;
                }
                let mut chans = [[0u8; 5]; 16];
                for (c, slot) in chans.iter_mut().enumerate() {
                    *slot = bytes_at::<5>(data, p + 4 + c * 5)?;
                }
                midisetup.insert(sid, chans);
                p += 0x54;
            }
        }
        let keymaps = bank_mem_list(data, lo, ls, keymap_off)?;
        let layers = bank_mem_list(data, lo, ls, layer_off)?;
        let Some(group) = group else {
            bail!("the instrument bank is not a MusyX group");
        };
        let samples = group.samples.iter().map(|s| (s.id, s.clone())).collect();
        Ok(Bank {
            data: data.to_vec(),
            group,
            id: gid,
            typ,
            pages,
            drum_pages,
            macros,
            curves,
            midisetup,
            keymaps,
            layers,
            samples,
            pcm: HashMap::new(),
        })
    }

    /// The sample and key a macro plays (`_macro_voice` in the Python).
    pub(crate) fn macro_voice(&self, mid: u16, key: i64, depth: u32) -> Result<Option<Found>> {
        let Some(&(a, b)) = self.macros.get(&mid) else {
            return Ok(None);
        };
        if depth > 4 {
            return Ok(None);
        }
        let mut key = key;
        let mut adsr = DEFAULT_ADSR;
        let mut fixed = false;
        let mut q = a;
        while q < b {
            let w = bytes_at::<8>(&self.data, q)?;
            let w0 = u32::from_be_bytes([w[0], w[1], w[2], w[3]]);
            let op = w0 & 0x7F;
            let arg = ((w0 >> 8) & 0xFFFF) as u16;
            match op {
                0 => return Ok(None),
                0x18 => {
                    // ADD_KEY: a signed byte
                    key += i64::from(((w0 >> 8) & 0xFF) as u8 as i8);
                }
                0x19 => {
                    // SET_KEY
                    key = i64::from((w0 >> 8) & 0xFF);
                    fixed = true;
                }
                0x0C => {
                    // SET_ADSR (curve table id)
                    if let Some(c) = self.curves.get(&arg) {
                        adsr = *c;
                    }
                }
                0x10 => {
                    // START_SAMPLE
                    let Some(s) = self.samples.get(&arg) else {
                        return Ok(None);
                    };
                    return Ok(Some(Found {
                        sample: s.clone(),
                        key,
                        adsr,
                        fixed,
                    }));
                }
                0x08 => {
                    // PLAY_MACRO (spawns another macro)
                    if let Some(r) = self.macro_voice(arg, key, depth + 1)? {
                        return Ok(Some(r));
                    }
                }
                _ => {}
            }
            q += 8;
        }
        Ok(None)
    }

    /// The voices a note on `key` plays with `program` (`voices` in the Python).
    pub fn voices(&self, program: u8, key: u8, drum: bool) -> Result<Vec<Voice>> {
        let table = if drum { &self.drum_pages } else { &self.pages };
        let Some(&mid) = table.get(&program) else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        if mid & 0x8000 != 0 && self.layers.contains_key(&mid) {
            let (a, b) = self.layers[&mid];
            let num = u32_at(&self.data, a)?;
            let avail = (b as i64 - a as i64 - 4).div_euclid(12);
            let count = i64::from(num).min(avail).max(0) as usize;
            for i in 0..count {
                let r = bytes_at::<9>(&self.data, a + 4 + i * 12)?;
                let m = u16::from_be_bytes([r[0], r[1]]);
                let (lo, hi) = (r[2], r[3]);
                let tr = i64::from(r[4] as i8);
                let vol = r[5];
                let pan = r[8];
                if lo <= key && key <= hi {
                    if let Some(f) = self.macro_voice(m, i64::from(key) + tr, 0)? {
                        out.push(Voice {
                            sample: f.sample,
                            key: f.key,
                            volume: f64::from(vol) / 127.0,
                            pan,
                            adsr: f.adsr,
                        });
                    }
                }
            }
        } else if mid & 0x4000 != 0 && self.keymaps.contains_key(&mid) {
            let (a, b) = self.keymaps[&mid];
            let at = a + usize::from(key) * 8;
            if at + 8 <= b {
                let r = bytes_at::<8>(&self.data, at)?;
                let m = u16::from_be_bytes([r[0], r[1]]);
                let tr = i64::from(r[2] as i8);
                let pan = r[3];
                if m != 0xFFFF {
                    if let Some(f) = self.macro_voice(m, i64::from(key) + tr, 0)? {
                        out.push(Voice {
                            sample: f.sample,
                            key: f.key,
                            volume: 1.0,
                            pan,
                            adsr: f.adsr,
                        });
                    }
                }
            }
        } else if let Some(f) = self.macro_voice(mid, i64::from(key), 0)? {
            out.push(Voice {
                sample: f.sample,
                key: f.key,
                volume: 1.0,
                pan: 64,
                adsr: f.adsr,
            });
        }
        Ok(out)
    }

    /// A sample's PCM as f32 in -1..1, decoded once and cached by sample id.
    pub fn pcm(&mut self, s: &Sample) -> Result<&[f32]> {
        if !self.pcm.contains_key(&s.id) {
            let raw = musyx::decode(&self.data, &self.group, s, None)?;
            let arr: Vec<f32> = raw
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| f32::from(i16::from_le_bytes(*c)) / 32768.0)
                .collect();
            self.pcm.insert(s.id, arr);
        }
        self.pcm
            .get(&s.id)
            .map(Vec::as_slice)
            .ok_or_else(|| anyhow!("sample {} vanished from the cache", s.id))
    }

    /// The instrument bank's parsed MusyX group.
    pub fn group(&self) -> &Group {
        &self.group
    }
}

/// `[(tick, seconds_at_tick, seconds_per_tick)]` for converting ticks.
fn tempo_map(song: &Song) -> Vec<(i64, f64, f64)> {
    let mut out: Vec<(i64, f64, f64)> = Vec::new();
    let mut t_prev: i64 = 0;
    let mut sec = 0.0f64;
    let mut bpm: i64 = song
        .tempo
        .first()
        .map(|t| i64::from(t.1))
        .unwrap_or(i64::from(song.bpm));
    let mut sorted = song.tempo.clone();
    sorted.sort();
    for (tick, b) in sorted {
        let tick = i64::from(tick);
        sec += (tick - t_prev) as f64 * 60.0 / ((bpm.max(1) * PPQ64) as f64);
        t_prev = tick;
        bpm = i64::from(b);
        out.push((tick, sec, 60.0 / ((bpm.max(1) * PPQ64) as f64)));
    }
    if out.first().is_none_or(|x| x.0 != 0) {
        out.insert(
            0,
            (0, 0.0, 60.0 / ((i64::from(song.bpm).max(1) * PPQ64) as f64)),
        );
    }
    out
}

fn seconds(tmap: &[(i64, f64, f64)], tick: i64) -> f64 {
    for &(t, s, spt) in tmap.iter().rev() {
        if tick >= t {
            return s + (tick - t) as f64 * spt;
        }
    }
    0.0
}

/// `numpy.linspace(start, stop, num, endpoint=...)` for float64.
fn linspace(start: f64, stop: f64, num: usize, endpoint: bool) -> Vec<f64> {
    let div = if endpoint { num.saturating_sub(1) } else { num };
    let delta = stop - start;
    let mut y: Vec<f64> = (0..num).map(|i| i as f64).collect();
    if div > 0 {
        let step = delta / div as f64;
        if step == 0.0 {
            for v in &mut y {
                *v /= div as f64;
                *v *= delta;
            }
        } else {
            for v in &mut y {
                *v *= step;
            }
        }
    } else {
        for v in &mut y {
            *v *= delta;
        }
    }
    for v in &mut y {
        *v += start;
    }
    if endpoint && num > 1 {
        y[num - 1] = stop;
    }
    y
}

/// Linear ADSR over `n` samples with key-off at `held`.
fn envelope(n: usize, held: usize, rate: u32, adsr: [f64; 4]) -> Vec<f64> {
    let [at, dt, sl, _rt] = adsr;
    let rate = f64::from(rate);
    let mut env = vec![1.0f64; n];
    let a = ((at * rate) as usize).min(held);
    if a > 0 {
        env[..a].copy_from_slice(&linspace(0.0, 1.0, a, false));
    }
    let d = ((dt * rate) as usize).min(held.saturating_sub(a));
    if d > 0 {
        env[a..a + d].copy_from_slice(&linspace(1.0, sl, d, false));
    }
    if a + d < held {
        let v = if dt > 0.0 { sl } else { 1.0 };
        for x in &mut env[a + d..held] {
            *x = v;
        }
    }
    if n > held {
        let level = if held > 0 { env[held - 1] } else { 1.0 };
        let r = n - held;
        for (i, v) in linspace(level, 0.0, r, true).into_iter().enumerate() {
            env[held + i] = v.powf(1.5);
        }
    }
    env
}

/// `numpy.interp(pos, arange(len(src)), src)`: linear between integer points.
/// `src` has at least two samples.
fn interp(pos: &[f64], src: &[f32]) -> Vec<f64> {
    let last_index = src.len() - 1;
    let last = last_index as f64;
    let fp = |i: usize| f64::from(src[i]);
    pos.iter()
        .map(|&x| {
            if x < 0.0 {
                fp(0)
            } else if x >= last {
                fp(last_index)
            } else {
                let j = x.floor() as usize;
                let slope = fp(j + 1) - fp(j);
                slope * (x - j as f64) + fp(j)
            }
        })
        .collect()
}

/// Unnormalised float64 stereo mix of one song.
pub fn render_pcm(
    song: &Song,
    bank: &mut Bank,
    rate: u32,
    setup_id: Option<u16>,
) -> Result<Vec<[f64; 2]>> {
    let tmap = tempo_map(song);
    let max_release = bank.curves.values().map(|c| c[3]).fold(RELEASE, f64::max);
    let total = seconds(&tmap, song.ticks()) + max_release + 0.1;
    let n_out = (total * f64::from(rate)) as usize + 1;
    let mut mix = vec![[0.0f64; 2]; n_out];
    // the Python dicts: channels 0..15 start as (program 0, volume 100, pan 64),
    // and a control or program event can add channels beyond those
    let mut program: HashMap<u8, u8> = (0..16u8).map(|c| (c, 0)).collect();
    let mut volume: HashMap<u8, u8> = (0..16u8).map(|c| (c, 100)).collect();
    let mut pan: HashMap<u8, u8> = (0..16u8).map(|c| (c, 64)).collect();
    if let Some(setup) = setup_id.and_then(|id| bank.midisetup.get(&id)).copied() {
        for (c, e) in setup.iter().enumerate() {
            let c = c as u8;
            let [prog, vol, pn, _rev, _cho] = *e;
            let table = if c == 9 {
                &bank.drum_pages
            } else {
                &bank.pages
            };
            if table.contains_key(&prog) {
                program.insert(c, prog);
            }
            volume.insert(c, vol);
            pan.insert(c, pn);
        }
    }
    for ev in &song.events {
        let c = ev.channel;
        match ev.kind {
            EventKind::Program => {
                // like DoPrgChange: a program without a page is ignored and the
                // channel keeps its previous instrument
                let table = if c == 9 {
                    &bank.drum_pages
                } else {
                    &bank.pages
                };
                if table.contains_key(&ev.a) {
                    program.insert(c, ev.a);
                }
                continue;
            }
            EventKind::Control => {
                if ev.a == 7 {
                    volume.insert(c, ev.b);
                } else if ev.a == 10 {
                    pan.insert(c, ev.b);
                }
                continue;
            }
            EventKind::Note => {}
        }
        let start = seconds(&tmap, ev.time);
        let dur = (seconds(&tmap, ev.time + i64::from(ev.length)) - start).max(0.02);
        let prog = *program
            .get(&c)
            .ok_or_else(|| anyhow!("channel {c} has no program"))?;
        for v in bank.voices(prog, ev.a, c == 9)? {
            let base = i64::from(v.sample.base_note);
            let src = bank.pcm(&v.sample)?;
            if src.len() < 2 {
                continue;
            }
            let ratio = (2.0f64.powf((v.key - base) as f64 / 12.0) * f64::from(v.sample.rate))
                / f64::from(rate);
            let mut n = ((dur + v.adsr[3]) * f64::from(rate)) as usize;
            let looped = v.sample.loop_length > 0
                && u64::from(v.sample.loop_start) + u64::from(v.sample.loop_length)
                    <= src.len() as u64;
            let mut pos: Vec<f64> = (0..n).map(|i| i as f64 * ratio).collect();
            if looped {
                let ls = f64::from(v.sample.loop_start);
                let ll = f64::from(v.sample.loop_length);
                for p in pos.iter_mut() {
                    if *p >= ls + ll {
                        *p = ls + ((*p - ls) % ll);
                    }
                }
            } else {
                let lim = (src.len() - 1) as f64;
                n = pos.iter().filter(|&&p| p < lim).count();
                pos.truncate(n);
            }
            if n == 0 {
                continue;
            }
            let samp = interp(&pos, src);
            let held = ((dur * f64::from(rate)) as usize).min(n);
            let env = envelope(n, held, rate, v.adsr);
            let vol_c = *volume
                .get(&c)
                .ok_or_else(|| anyhow!("channel {c} has no volume"))?;
            let pan_c = *pan
                .get(&c)
                .ok_or_else(|| anyhow!("channel {c} has no pan"))?;
            let amp = (f64::from(ev.b) / 127.0) * (f64::from(vol_c) / 127.0) * v.volume;
            let p = ((i64::from(pan_c) + i64::from(v.pan)) as f64 / 2.0) / 127.0;
            let ang = p * PI / 2.0;
            let (l, r) = (ang.cos(), ang.sin());
            let i0 = (start * f64::from(rate)) as usize;
            let i1 = (i0 + n).min(n_out);
            if i1 > i0 {
                for j in 0..i1 - i0 {
                    let seg = samp[j] * env[j] * amp;
                    mix[i0 + j][0] += seg * l;
                    mix[i0 + j][1] += seg * r;
                }
            }
        }
    }
    Ok(mix)
}

/// Peak-normalise to 90% and write 16-bit stereo WAV.
fn to_wav(mix: &[[f64; 2]], rate: u32) -> Result<Vec<u8>> {
    let mut peak = 0.0f64;
    for m in mix {
        for &x in m {
            peak = peak.max(x.abs());
        }
    }
    let peak = if peak == 0.0 { 1.0 } else { peak };
    let mut pcm = Vec::with_capacity(mix.len() * 4);
    for m in mix {
        for &x in m {
            let v = (x / peak * 0.9 * 32767.0).clamp(-32768.0, 32767.0);
            pcm.extend_from_slice(&(v as i16).to_le_bytes());
        }
    }
    dsp::wav(&pcm, rate, 2)
}

/// Stereo 16-bit WAV of the song; `setup_id` selects the bank's MIDISETUP
/// (initial program, volume and pan per channel) the way the game does.
pub fn render(song: &Song, bank: &mut Bank, rate: u32, setup_id: Option<u16>) -> Result<Vec<u8>> {
    to_wav(&render_pcm(song, bank, rate, setup_id)?, rate)
}

/// Several songs played together, as the menus do with their sequence
/// slots; each is repeated `loops` times back to back before mixing.
pub fn render_layered(
    songs: &[(Song, Option<u16>)],
    bank: &mut Bank,
    rate: u32,
    loops: i64,
) -> Result<Vec<u8>> {
    let mut parts: Vec<Vec<[f64; 2]>> = Vec::new();
    for (s, setup) in songs {
        let mut pcm = render_pcm(s, bank, rate, *setup)?;
        if loops > 1 {
            let body_len = (seconds(&tempo_map(s), s.ticks()) * f64::from(rate)) as usize;
            let body = pcm[..body_len.min(pcm.len())].to_vec();
            let mut joined = Vec::with_capacity(body.len() * (loops as usize - 1) + pcm.len());
            for _ in 1..loops {
                joined.extend_from_slice(&body);
            }
            joined.extend_from_slice(&pcm);
            pcm = joined;
        }
        parts.push(pcm);
    }
    let n = parts
        .iter()
        .map(Vec::len)
        .max()
        .ok_or_else(|| anyhow!("no songs to render"))?;
    let mut mix = vec![[0.0f64; 2]; n];
    for p in &parts {
        for (i, v) in p.iter().enumerate() {
            mix[i][0] += v[0];
            mix[i][1] += v[1];
        }
    }
    to_wav(&mix, rate)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::musyx::tests::synthetic_group;
    use crate::song::Event;

    #[test]
    fn linspace_matches_numpy() {
        assert_eq!(linspace(0.0, 1.0, 4, false), vec![0.0, 0.25, 0.5, 0.75]);
        assert_eq!(linspace(0.0, 1.0, 5, true), vec![0.0, 0.25, 0.5, 0.75, 1.0]);
        assert_eq!(linspace(0.5, 0.25, 1, true), vec![0.5]);
    }

    #[test]
    fn interp_is_linear_between_points() {
        let src = [0.0f32, 1.0, 3.0];
        assert_eq!(
            interp(&[0.0, 0.5, 1.5, 2.0], &src),
            vec![0.0, 0.5, 2.0, 3.0]
        );
    }

    #[test]
    fn envelope_sustains_then_releases() {
        // no attack or decay: full level until key-off at 4, then a release
        // that starts from the held level
        let env = envelope(6, 4, 1, DEFAULT_ADSR);
        assert_eq!(env, vec![1.0, 1.0, 1.0, 1.0, 1.0, 0.0]);
    }

    #[test]
    fn tempo_map_and_seconds() {
        let song = Song {
            offset: 0,
            bpm: 120,
            tempo: vec![(0, 120)],
            channels: Vec::new(),
            events: vec![Event {
                time: 0,
                kind: EventKind::Note,
                channel: 0,
                a: 60,
                b: 100,
                length: 384,
            }],
            track_count: 1,
        };
        let tmap = tempo_map(&song);
        assert_eq!(tmap.len(), 1);
        assert_eq!(seconds(&tmap, 384), 0.5);
    }

    #[test]
    fn bank_of_an_sfx_group_has_no_pages() {
        // a synthetic group is an sfx group, so the bank has no page tables
        let data = synthetic_group(&[vec![5; 28]]);
        let bank = Bank::new(&data).unwrap();
        assert!(bank.pages.is_empty());
        assert!(bank.voices(0, 60, false).unwrap().is_empty());
        assert_eq!(bank.samples.len(), 1);
    }
}
