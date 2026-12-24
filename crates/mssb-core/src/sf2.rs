//! Port of zzzzdat/sf2.py.
//!
//! SoundFont 2 (.sf2) export of MusyX groups.
//!
//! A group already holds everything a SoundFont wants, under other names: its
//! DSP-ADPCM samples become the `smpl` chunk (decoded to PCM16), and the
//! macro / layer / keymap graph the renderer walks becomes preset and instrument
//! zones. Which presets a group gets depends on its type:
//!
//! * a song group (the instrument bank) has *page* tables (program number to
//!   macro), so each normal page becomes a melodic preset in bank 0 and each
//!   drum page a preset in bank 128, the way General MIDI players expect;
//! * an sfx group has no pages, so each entry of its FX table becomes a preset,
//!   128 to a bank, named after the sound-effect id.
//!
//! A match's file has its effects first and the songs' instruments after them. The instruments
//! then get the banks above, so that an exported MIDI file finds them, and the effects start at
//! bank 1.
//!
//! A zone follows what `player` does, as far as the format allows. The sample's base note is the
//! root key. A macro's ADD_KEY (and a layer's or keymap's transpose) become `coarseTune` and
//! its cents `fineTune`, and a macro whose SET_KEY pins the pitch gets `scaleTuning` 0 so the
//! played key no longer moves it. Volumes go through MusyX's curve. Drums that cut each other
//! off share an `exclusiveClass`, and a sample that plays to its end whatever the note's length
//! gets the longest release. Loops come from the sample directory.
//!
//! Volume envelopes come from the macro's curve table. A SoundFont's envelope falls evenly in dB
//! and MusyX's in amplitude, so each fall gets the length that keeps its energy (`fall`). A
//! SoundFont has no place for the vibrato that these macros hang on the modulation wheel at
//! their own speed, nor for the game's reverb.
//!
//! Reference: SoundFont 2.04 specification, sections 6 (RIFF layout), 7 (record
//! formats) and 8 (generators).
//!
//! Differences from the Python: where a record field would not fit its
//! SoundFont width, the Python `struct.pack` raises. These return `Err`.

use std::collections::{HashMap, HashSet};

use anyhow::{anyhow, Result};

use crate::instruments::{self, Instrument};
use crate::musyx::{self, bytes_at, u32_at, Sample};
use crate::player;
use crate::render::{Bank, DEFAULT_ADSR};

// generator operators (SF2 8.1.3)
const KEY_RANGE: u16 = 43;
const PAN: u16 = 17;
const ATTACK: u16 = 34;
const DECAY: u16 = 36;
const SUSTAIN: u16 = 37;
const RELEASE: u16 = 38;
const INSTRUMENT: u16 = 41;
const ATTENUATION: u16 = 48;
const COARSE_TUNE: u16 = 51;
const FINE_TUNE: u16 = 52;
const SAMPLE_ID: u16 = 53;
const SAMPLE_MODES: u16 = 54;
const SCALE_TUNING: u16 = 56;
const EXCLUSIVE_CLASS: u16 = 57;
const ROOT_KEY: u16 = 58;

/// zero samples the spec requires after each sample
const TERMINAL_SAMPLES: usize = 46;
/// a runaway keymap must not produce an unusable file
const MAX_ZONES: usize = 512;

fn pad(mut b: Vec<u8>) -> Vec<u8> {
    if b.len() % 2 == 1 {
        b.push(0);
    }
    b
}

fn chunk(tag: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + body.len() + 1);
    out.extend_from_slice(tag);
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend(pad(body.to_vec()));
    out
}

fn list(tag: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(12 + body.len() + 1);
    out.extend_from_slice(b"LIST");
    out.extend_from_slice(&((body.len() + 4) as u32).to_le_bytes());
    out.extend_from_slice(tag);
    out.extend(pad(body.to_vec()));
    out
}

/// A 20-byte name: ASCII (other characters become `?`), cut to 19 bytes.
fn name(s: &str) -> [u8; 20] {
    let mut b: Vec<u8> = s
        .chars()
        .map(|c| if c.is_ascii() { c as u8 } else { b'?' })
        .collect();
    b.truncate(19);
    let mut out = [0u8; 20];
    out[..b.len()].copy_from_slice(&b);
    out
}

fn push_u16(out: &mut Vec<u8>, v: usize) -> Result<()> {
    let v = u16::try_from(v).map_err(|_| anyhow!("{v} does not fit a 16-bit SoundFont field"))?;
    out.extend_from_slice(&v.to_le_bytes());
    Ok(())
}

fn push_u32(out: &mut Vec<u8>, v: usize) -> Result<()> {
    let v = u32::try_from(v).map_err(|_| anyhow!("{v} does not fit a 32-bit SoundFont field"))?;
    out.extend_from_slice(&v.to_le_bytes());
    Ok(())
}

/// Seconds as SF2 timecents (1200 * log2 s), floored at the 1 ms minimum.
fn tc(seconds: f64) -> i64 {
    if seconds <= 0.0005 {
        return -12000;
    }
    let v = (1200.0 * seconds.log2()).round_ties_even() as i64;
    v.clamp(-12000, 8000)
}

/// How long a fall takes for a SoundFont, which counts to 100 dB down. A straight fall to `level`
/// passes there at the same time. One to nearly nothing has the energy of an even fall that is
/// 7.7 (10 ln 10 / 3) times as long.
fn fall(seconds: f64, level: f64) -> f64 {
    let db = -20.0 * level.max(1e-5).log10();
    seconds * 100.0 / db.clamp(1.0, 13.0)
}

/// A linear gain as centibels of attenuation.
fn cb(gain: f64) -> i64 {
    if gain >= 1.0 {
        return 0;
    }
    if gain <= 0.0 {
        return 1440;
    }
    let v = (-200.0 * gain.log10()).round_ties_even() as i64;
    v.clamp(0, 1440)
}

/// One instrument zone: a key range playing one sample.
#[derive(Debug, Clone, PartialEq)]
struct Zone {
    lo: i64,
    hi: i64,
    /// index into the shdr records
    sample: i64,
    root: i64,
    coarse: i64,
    fine: i64,
    scale: i64,
    pan: i64,
    atten: i64,
    adsr: [f64; 4],
    looped: bool,
    whole: bool,
    class: u8,
}

impl Zone {
    /// Whether only the key range differs.
    fn same_key(&self, o: &Zone) -> bool {
        let moved = Zone {
            lo: self.lo,
            hi: self.hi,
            ..o.clone()
        };
        *self == moved
    }

    /// The generator list, in the order the Python appends it. SAMPLE_ID is
    /// last (SF2 7.9).
    fn generators(&self) -> Vec<(u16, u16)> {
        let mut g = vec![(KEY_RANGE, (self.lo | (self.hi << 8)) as u16)];
        if self.pan != 0 {
            g.push((PAN, (self.pan & 0xFFFF) as u16));
        }
        if self.atten != 0 {
            g.push((ATTENUATION, self.atten as u16));
        }
        let [at, dt, sl, rt] = self.adsr;
        if at > 0.0005 {
            g.push((ATTACK, (tc(at) & 0xFFFF) as u16));
        }
        if dt > 0.0005 {
            g.push((DECAY, (tc(fall(dt, sl)) & 0xFFFF) as u16));
            g.push((SUSTAIN, cb(sl) as u16));
        }
        let release = if self.whole && !self.looped {
            f64::MAX
        } else {
            fall(rt, 0.0)
        };
        g.push((RELEASE, (tc(release) & 0xFFFF) as u16));
        if self.coarse != 0 {
            g.push((COARSE_TUNE, (self.coarse & 0xFFFF) as u16));
        }
        if self.fine != 0 {
            g.push((FINE_TUNE, (self.fine & 0xFFFF) as u16));
        }
        if self.scale != 100 {
            g.push((SCALE_TUNING, self.scale as u16));
        }
        if self.class != 0 {
            g.push((EXCLUSIVE_CLASS, self.class.into()));
        }
        g.push((SAMPLE_MODES, u16::from(self.looped)));
        g.push((ROOT_KEY, self.root as u16));
        g.push((SAMPLE_ID, self.sample as u16));
        g
    }
}

#[allow(clippy::too_many_arguments)]
fn zone(
    bank: &Bank,
    mid: u16,
    index: &HashMap<u16, (i64, bool)>,
    lo: i64,
    hi: i64,
    transpose: i64,
    gain: f64,
    pan: i64,
) -> Result<Option<Zone>> {
    let Some(r) = bank.macro_voice(mid, 0, 0)? else {
        return Ok(None);
    };
    let Some(&(n, looped)) = index.get(&r.sample.id) else {
        return Ok(None);
    };
    let base = i64::from(r.sample.base_note);
    let root = if (0..=127).contains(&base) { base } else { 60 };
    // the renderer pitches by (key + transpose + delta) - base_note; SF2 pitches
    // by (key - root) + coarseTune, and by coarseTune alone when scaleTuning is 0
    let coarse = if r.fixed {
        r.key - base
    } else {
        transpose + r.key + root - base
    };
    let pan_units = (((pan - 64) as f64) / 63.0 * 500.0).round_ties_even() as i64;
    Ok(Some(Zone {
        lo,
        hi,
        sample: n,
        root,
        coarse: coarse.clamp(-120, 120),
        fine: r.cents.clamp(-99, 99),
        scale: if r.fixed { 0 } else { 100 },
        pan: pan_units.clamp(-500, 500),
        atten: cb(f64::from(player::gain(gain as f32))),
        adsr: r.adsr,
        looped,
        whole: r.whole,
        class: r.class,
    }))
}

/// The zones one page (or FX table) macro id resolves to: a layer gives a zone
/// per key span, a keymap a zone per run of keys, a plain macro one.
fn zones(bank: &Bank, mid: u16, index: &HashMap<u16, (i64, bool)>) -> Result<Vec<Zone>> {
    let mut out: Vec<Zone> = Vec::new();
    if mid & 0x8000 != 0 && bank.layers.contains_key(&mid) {
        let (a, b) = bank.layers[&mid];
        let num = u32_at(&bank.data, a)?;
        let avail = (b as i64 - a as i64 - 4).div_euclid(12);
        let count = i64::from(num).min(avail).min(MAX_ZONES as i64).max(0) as usize;
        for i in 0..count {
            let r = bytes_at::<9>(&bank.data, a + 4 + i * 12)?;
            let m = u16::from_be_bytes([r[0], r[1]]);
            let (lo, hi) = (i64::from(r[2]), i64::from(r[3]));
            let tr = i64::from(r[4] as i8);
            let vol = r[5];
            let pan = i64::from(r[8]);
            if lo > hi {
                continue;
            }
            if let Some(z) = zone(bank, m, index, lo, hi, tr, f64::from(vol) / 127.0, pan)? {
                out.push(z);
            }
        }
    } else if mid & 0x4000 != 0 && bank.keymaps.contains_key(&mid) {
        let (a, b) = bank.keymaps[&mid];
        // index of the last zone, when the previous key produced one
        let mut prev: Option<usize> = None;
        for key in 0..128usize {
            if a + key * 8 + 8 > b {
                break;
            }
            let r = bytes_at::<8>(&bank.data, a + key * 8)?;
            let m = u16::from_be_bytes([r[0], r[1]]);
            let tr = i64::from(r[2] as i8);
            let pan = i64::from(r[3]);
            let k = key as i64;
            let z = if m != 0xFFFF {
                zone(bank, m, index, k, k, tr, 1.0, pan)?
            } else {
                None
            };
            match (z, prev) {
                // a run of keys playing the same thing is one zone
                (Some(z), Some(p)) if out[p].same_key(&z) => out[p].hi = k,
                (Some(z), _) => {
                    out.push(z);
                    prev = Some(out.len() - 1);
                }
                (None, _) => prev = None,
            }
        }
    } else if let Some(z) = zone(bank, mid, index, 0, 127, 0, 1.0, 64)? {
        out.push(z);
    }
    out.truncate(MAX_ZONES);
    Ok(out)
}

/// One preset: (bank number, preset number, name, zones).
struct Preset {
    bank: i64,
    num: i64,
    name: String,
    zones: Vec<Zone>,
}

/// The instruments and drum kits of a bank for songs.
fn song_presets(bank: &Bank, index: &HashMap<u16, (i64, bool)>) -> Result<Vec<Preset>> {
    let mut out = Vec::new();
    for i in bank.instruments() {
        let z = match bank.page(i.number, i.drums) {
            Some(mid) => zones(bank, mid, index)?,
            None => Vec::new(),
        };
        if !z.is_empty() {
            out.push(Preset {
                bank: if i.drums { 128 } else { 0 },
                num: i.number.into(),
                name: format!("{} {}", i.number, instruments::sound(i)),
                zones: z,
            });
        }
    }
    Ok(out)
}

/// A sample of an instrument, for programs that can't open a SoundFont.
pub struct Voice {
    pub sample: Sample,
    /// The keys that play it.
    pub keys: (u8, u8),
    /// It has the same pitch on each of its keys.
    pub fixed: bool,
    /// The key that plays the recording as it is, and how many cents higher that key sounds.
    pub note: i64,
    pub cents: i64,
    /// Tenths of a dB that it is quieter by.
    pub quieter: i64,
}

/// What an instrument of the songs plays.
pub fn voices(bank: &Bank, i: Instrument) -> Result<Vec<Voice>> {
    let samples = &bank.group.samples;
    let index = samples.iter().enumerate();
    let index = index.map(|(n, s)| (s.id, (n as i64, false))).collect();
    let Some(mid) = bank.page(i.number, i.drums) else {
        return Ok(Vec::new());
    };
    let voice = |z: Zone| Voice {
        sample: samples[z.sample as usize].clone(),
        keys: (z.lo as u8, z.hi as u8),
        fixed: z.scale == 0,
        note: if z.scale == 0 { z.lo } else { z.root } - z.coarse,
        cents: z.fine,
        quieter: z.atten,
    };
    Ok(zones(bank, mid, &index)?.into_iter().map(voice).collect())
}

fn presets(bank: &Bank, index: &HashMap<u16, (i64, bool)>) -> Result<Vec<Preset>> {
    let mut out = Vec::new();
    let songs = if bank.typ == 0 {
        None
    } else {
        Bank::for_songs(&bank.data).ok()
    };
    let first = i64::from(songs.is_some());
    for (n, f) in bank.group.sfx.iter().enumerate().filter(|_| bank.typ != 0) {
        let z = zones(bank, f.macro_id, index)?;
        if !z.is_empty() {
            out.push(Preset {
                bank: first + (n / 128) as i64,
                num: (n % 128) as i64,
                name: format!("sfx {:04x}", f.id),
                zones: z,
            });
        }
    }
    out.extend(song_presets(songs.as_ref().unwrap_or(bank), index)?);
    if !out.is_empty() {
        return Ok(out);
    }
    // nothing resolved (or a group with no FX table): still give every sample a
    // home, one per key, so the file opens somewhere useful
    let ordered: Vec<(&musyx::Sample, (i64, bool))> = bank
        .group
        .samples
        .iter()
        .filter_map(|s| index.get(&s.id).map(|&e| (s, e)))
        .collect();
    for (ci, part) in ordered.chunks(128).enumerate() {
        let zones: Vec<Zone> = part
            .iter()
            .enumerate()
            .map(|(k, (s, (n, looped)))| {
                let base = i64::from(s.base_note);
                Zone {
                    lo: k as i64,
                    hi: k as i64,
                    sample: *n,
                    root: if (0..=127).contains(&base) { base } else { 60 },
                    coarse: 0,
                    fine: 0,
                    scale: 100,
                    pan: 0,
                    atten: 0,
                    adsr: DEFAULT_ADSR,
                    looped: *looped,
                    whole: false,
                    class: 0,
                }
            })
            .collect();
        if !zones.is_empty() {
            let c = ci * 128;
            out.push(Preset {
                bank: ci as i64,
                num: 0,
                name: format!("Samples {}-{}", c + 1, c + zones.len()),
                zones,
            });
        }
    }
    Ok(out)
}

/// One MusyX group file as a SoundFont 2 bank.
pub fn build(data: &[u8], title: &str) -> Result<Vec<u8>> {
    let bank = Bank::new(data)?;
    make(&bank, title, None)
}

/// Only the instruments that songs play with, and their samples.
pub fn build_songs(bank: &Bank, title: &str) -> Result<Vec<u8>> {
    let mut used = HashSet::new();
    for i in bank.instruments() {
        used.extend(voices(bank, i)?.iter().map(|v| v.sample.id));
    }
    make(bank, title, Some(&used))
}

fn make(bank: &Bank, title: &str, only: Option<&HashSet<u16>>) -> Result<Vec<u8>> {
    let g = bank.group();
    let data = &bank.data;

    let mut smpl: Vec<u8> = Vec::new();
    let mut shdr: Vec<u8> = Vec::new();
    // MusyX sample id -> (shdr index, loops)
    let mut index: HashMap<u16, (i64, bool)> = HashMap::new();
    for s in &g.samples {
        if index.contains_key(&s.id) || s.count < 2 || only.is_some_and(|o| !o.contains(&s.id)) {
            continue;
        }
        let pcm = musyx::decode(data, g, s, None)?;
        let n = pcm.len() / 2;
        if n < 2 {
            continue;
        }
        let start = smpl.len() / 2;
        smpl.extend_from_slice(&pcm[..n * 2]);
        smpl.extend(std::iter::repeat_n(0u8, TERMINAL_SAMPLES * 2));
        let looped =
            s.loop_length > 0 && u64::from(s.loop_start) + u64::from(s.loop_length) <= n as u64;
        let (ls, le) = if looped {
            let a = start + s.loop_start as usize;
            (a, a + s.loop_length as usize)
        } else {
            (start, start + n)
        };
        let pitch = if s.base_note <= 127 { s.base_note } else { 60 };
        shdr.extend(shdr_record(
            &format!("sample {:04x}", s.id),
            [start, start + n, ls, le, s.rate.max(400) as usize],
            pitch,
            1,
        )?);
        let idx = index.len() as i64;
        index.insert(s.id, (idx, looped));
    }

    let mut phdr: Vec<u8> = Vec::new();
    let mut pbag: Vec<u8> = Vec::new();
    let mut pgen: Vec<u8> = Vec::new();
    let mut inst: Vec<u8> = Vec::new();
    let mut ibag: Vec<u8> = Vec::new();
    let mut igen: Vec<u8> = Vec::new();
    let presets = match only {
        Some(_) => song_presets(bank, &index)?,
        None => presets(bank, &index)?,
    };
    for p in presets {
        phdr.extend_from_slice(&name(&p.name));
        push_u16(&mut phdr, p.num as usize)?;
        push_u16(&mut phdr, p.bank as usize)?;
        push_u16(&mut phdr, pbag.len() / 4)?;
        phdr.extend_from_slice(&[0u8; 12]);
        push_u16(&mut pbag, pgen.len() / 4)?;
        push_u16(&mut pbag, 0)?;
        push_u16(&mut pgen, usize::from(INSTRUMENT))?;
        push_u16(&mut pgen, inst.len() / 22)?;
        inst.extend_from_slice(&name(&p.name));
        push_u16(&mut inst, ibag.len() / 4)?;
        for z in &p.zones {
            push_u16(&mut ibag, igen.len() / 4)?;
            push_u16(&mut ibag, 0)?;
            for (op, amount) in z.generators() {
                igen.extend_from_slice(&op.to_le_bytes());
                igen.extend_from_slice(&amount.to_le_bytes());
            }
        }
    }
    phdr.extend_from_slice(&name("EOP"));
    push_u16(&mut phdr, 0)?;
    push_u16(&mut phdr, 0)?;
    push_u16(&mut phdr, pbag.len() / 4)?;
    phdr.extend_from_slice(&[0u8; 12]);
    push_u16(&mut pbag, pgen.len() / 4)?;
    push_u16(&mut pbag, 0)?;
    inst.extend_from_slice(&name("EOI"));
    push_u16(&mut inst, ibag.len() / 4)?;
    push_u16(&mut ibag, igen.len() / 4)?;
    push_u16(&mut ibag, 0)?;
    pgen.extend_from_slice(&[0u8; 4]);
    igen.extend_from_slice(&[0u8; 4]);
    shdr.extend(shdr_record("EOS", [0; 5], 0, 0)?);
    let module = [0u8; 10]; // the terminal modulator; this writer uses none

    let mut info = chunk(b"ifil", &[2, 0, 1, 0]);
    info.extend(chunk(b"isng", b"EMU8000\0"));
    let mut inam: Vec<u8> = name_bytes(title).into_iter().take(255).collect();
    inam.push(0);
    info.extend(chunk(b"INAM", &pad(inam)));
    info.extend(chunk(b"ISFT", b"zzzzdat\0"));
    let sdta = chunk(b"smpl", &smpl);
    let mut pdta = chunk(b"phdr", &phdr);
    pdta.extend(chunk(b"pbag", &pbag));
    pdta.extend(chunk(b"pmod", &module));
    pdta.extend(chunk(b"pgen", &pgen));
    pdta.extend(chunk(b"inst", &inst));
    pdta.extend(chunk(b"ibag", &ibag));
    pdta.extend(chunk(b"imod", &module));
    pdta.extend(chunk(b"igen", &igen));
    pdta.extend(chunk(b"shdr", &shdr));
    let mut body = b"sfbk".to_vec();
    body.extend(list(b"INFO", &info));
    body.extend(list(b"sdta", &sdta));
    body.extend(list(b"pdta", &pdta));
    let mut out = b"RIFF".to_vec();
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend(body);
    Ok(out)
}

/// The Python `name.encode("ascii", "replace")`.
fn name_bytes(s: &str) -> Vec<u8> {
    s.chars()
        .map(|c| if c.is_ascii() { c as u8 } else { b'?' })
        .collect()
}

/// One 46-byte shdr record. `vals` is start, end, loop start, loop end, rate.
fn shdr_record(name_s: &str, vals: [usize; 5], pitch: u8, typ: u16) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(46);
    out.extend_from_slice(&name(name_s));
    for v in vals {
        push_u32(&mut out, v)?;
    }
    out.push(pitch);
    out.push(0); // pitch correction
    out.extend_from_slice(&0u16.to_le_bytes()); // sample link
    out.extend_from_slice(&typ.to_le_bytes());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::musyx::tests::synthetic_group;
    use crate::musyx::{self as mx, parse_group};

    /// Sizes of the pdta records (SF2 7.x).
    fn record_size(tag: &[u8]) -> usize {
        match tag {
            b"phdr" => 38,
            b"pbag" | b"ibag" | b"pmod" | b"imod" => 4,
            b"pgen" | b"igen" => 4,
            b"inst" => 22,
            b"shdr" => 46,
            _ => panic!("no record size for {tag:?}"),
        }
    }

    /// (tag, body) for each chunk in `buf`; a LIST is reported as "LIST" +
    /// its type, with its children as the body.
    fn chunks(buf: &[u8]) -> Vec<(Vec<u8>, Vec<u8>)> {
        let mut out = Vec::new();
        let mut off = 0;
        while off + 8 <= buf.len() {
            let tag = buf[off..off + 4].to_vec();
            let size = u32::from_le_bytes([buf[off + 4], buf[off + 5], buf[off + 6], buf[off + 7]])
                as usize;
            let body = &buf[off + 8..off + 8 + size];
            if tag == b"LIST" || tag == b"RIFF" {
                let mut name = b"LIST".to_vec();
                name.extend_from_slice(&body[..4]);
                out.push((name, body[4..].to_vec()));
            } else {
                out.push((tag, body.to_vec()));
            }
            off += 8 + size + size % 2;
        }
        out
    }

    /// The children of the LIST with this type.
    fn part<'a>(kids: &'a [(Vec<u8>, Vec<u8>)], list_type: &str) -> &'a [u8] {
        let key = format!("LIST{list_type}");
        kids.iter()
            .find(|(t, _)| t.as_slice() == key.as_bytes())
            .map(|(_, b)| b.as_slice())
            .expect("list present")
    }

    fn records(pdta: &[(Vec<u8>, Vec<u8>)], tag: &[u8]) -> Vec<Vec<u8>> {
        let body = pdta
            .iter()
            .find(|(t, _)| t.as_slice() == tag)
            .map(|(_, b)| b.clone())
            .expect("record chunk");
        let n = record_size(tag);
        assert_eq!(body.len() % n, 0);
        body.chunks(n).map(|c| c.to_vec()).collect()
    }

    fn gens(rec: &[u8]) -> Vec<(u16, u16)> {
        rec.chunks(4)
            .map(|c| {
                (
                    u16::from_le_bytes([c[0], c[1]]),
                    u16::from_le_bytes([c[2], c[3]]),
                )
            })
            .collect()
    }

    /// The synthetic group of the Python tests and its SoundFont.
    fn fixture() -> (Vec<u8>, Vec<u8>) {
        let data = synthetic_group(&[
            vec![1, 2, 3, 4, 5, 6, 7, -1, -2, -3, -4, -5, -6, -7],
            vec![3; 20],
        ]);
        let buf = build(&data, "test group").unwrap();
        (data, buf)
    }

    #[test]
    fn riff_layout() {
        let (_data, buf) = fixture();
        assert_eq!(&buf[..4], b"RIFF");
        assert_eq!(&buf[8..12], b"sfbk");
        let kids = chunks(&buf[12..]);
        let names: Vec<&[u8]> = kids.iter().map(|(t, _)| t.as_slice()).collect();
        assert_eq!(
            names,
            vec![b"LISTINFO".as_slice(), b"LISTsdta", b"LISTpdta"]
        );
        let info = chunks(part(&kids, "INFO"));
        let ifil = info.iter().find(|(t, _)| t == b"ifil").unwrap();
        assert_eq!(ifil.1, vec![2, 0, 1, 0]);
        let inam = info.iter().find(|(t, _)| t == b"INAM").unwrap();
        assert_eq!(
            inam.1
                .iter()
                .take_while(|&&b| b != 0)
                .copied()
                .collect::<Vec<u8>>(),
            b"test group"
        );
        let pdta = chunks(part(&kids, "pdta"));
        let tags: Vec<&[u8]> = pdta.iter().map(|(t, _)| t.as_slice()).collect();
        assert_eq!(
            tags,
            vec![
                b"phdr".as_slice(),
                b"pbag",
                b"pmod",
                b"pgen",
                b"inst",
                b"ibag",
                b"imod",
                b"igen",
                b"shdr"
            ]
        );
    }

    #[test]
    fn samples_and_terminal_records() {
        let (data, buf) = fixture();
        let kids = chunks(&buf[12..]);
        let sdta = chunks(part(&kids, "sdta"));
        let pdta = chunks(part(&kids, "pdta"));
        let smpl = sdta.iter().find(|(t, _)| t == b"smpl").unwrap().1.clone();
        let g = parse_group(&data).unwrap().unwrap();
        let shdr = records(&pdta, b"shdr");
        assert_eq!(shdr.len(), g.samples.len() + 1); // plus the EOS terminal
        assert_eq!(&shdr[shdr.len() - 1][..3], b"EOS");
        for (rec, want) in shdr.iter().zip(&g.samples) {
            let start = u32::from_le_bytes([rec[20], rec[21], rec[22], rec[23]]) as usize;
            let end = u32::from_le_bytes([rec[24], rec[25], rec[26], rec[27]]) as usize;
            let ls = u32::from_le_bytes([rec[28], rec[29], rec[30], rec[31]]) as usize;
            let le = u32::from_le_bytes([rec[32], rec[33], rec[34], rec[35]]) as usize;
            let rate = u32::from_le_bytes([rec[36], rec[37], rec[38], rec[39]]);
            assert_eq!(rate, want.rate);
            assert_eq!(rec[40], want.base_note);
            assert_eq!(end - start, want.count as usize);
            assert!(start <= ls && ls <= le && le <= end); // loop points inside the sample
            assert!(end * 2 <= smpl.len());
            let name: Vec<u8> = rec[..20].iter().copied().take_while(|&b| b != 0).collect();
            assert_eq!(name, format!("sample {:04x}", want.id).into_bytes());
        }
        // the samples are the decoded PCM, each followed by the terminal zeros
        let first = &shdr[0];
        let start = u32::from_le_bytes([first[20], first[21], first[22], first[23]]) as usize;
        let end = u32::from_le_bytes([first[24], first[25], first[26], first[27]]) as usize;
        let pcm = mx::decode(&data, &g, &g.samples[0], None).unwrap();
        assert_eq!(&smpl[start * 2..end * 2], &pcm[..]);
        assert_eq!(
            &smpl[end * 2..end * 2 + TERMINAL_SAMPLES * 2],
            &vec![0u8; TERMINAL_SAMPLES * 2][..]
        );
    }

    #[test]
    fn one_preset_per_sound_effect() {
        let (_data, buf) = fixture();
        let kids = chunks(&buf[12..]);
        let pdta = chunks(part(&kids, "pdta"));
        let phdr = records(&pdta, b"phdr");
        let pgen = records(&pdta, b"pgen");
        let names: Vec<String> = phdr
            .iter()
            .map(|r| {
                String::from_utf8(r[..20].iter().copied().take_while(|&b| b != 0).collect())
                    .unwrap()
            })
            .collect();
        assert_eq!(names, vec!["sfx 0300", "sfx 0301", "EOP"]);
        // preset and bank of each
        let pb: Vec<(u16, u16)> = phdr[..2]
            .iter()
            .map(|r| {
                (
                    u16::from_le_bytes([r[20], r[21]]),
                    u16::from_le_bytes([r[22], r[23]]),
                )
            })
            .collect();
        assert_eq!(pb, vec![(0, 0), (1, 0)]);
        // every preset zone selects its instrument
        assert_eq!(gens(&pgen[0]), vec![(INSTRUMENT, 0)]);
        assert_eq!(gens(&pgen[1]), vec![(INSTRUMENT, 1)]);
        let igen: Vec<(u16, u16)> = records(&pdta, b"igen").iter().map(|r| gens(r)[0]).collect();
        let zones: Vec<&(u16, u16)> = igen.iter().filter(|g| g.0 == KEY_RANGE).collect();
        assert_eq!(zones.len(), 2);
        assert!(zones.iter().all(|g| **g == (KEY_RANGE, 127 << 8)));
        let ids: Vec<u16> = igen
            .iter()
            .filter(|g| g.0 == SAMPLE_ID)
            .map(|g| g.1)
            .collect();
        assert_eq!(ids, vec![0, 1]);
        assert_eq!(records(&pdta, b"inst").len(), 3); // two instruments plus EOI
    }

    #[test]
    fn zone_pitch_and_envelope() {
        // A macro that adds to the key becomes coarseTune; one that pins the
        // key with SET_KEY becomes coarseTune with scaleTuning 0, and an ADSR
        // curve becomes the volume envelope generators.
        let data = synthetic_group(&[vec![1; 14]]);
        let mut bank = Bank::new(&data).unwrap();
        let index = HashMap::from([(0x100u16, (0i64, false))]);
        let s_base = i64::from(bank.group().samples[0].base_note);
        let m200 = bank.macros[&0x200];
        bank.macros = HashMap::from([(1u16, m200)]);
        let plain = zone(&bank, 1, &index, 0, 127, 3, 1.0, 64).unwrap().unwrap();
        assert_eq!(plain.coarse, 3);
        assert_eq!(plain.scale, 100);
        assert_eq!(plain.root, s_base);
        assert_eq!(plain.pan, 0);

        // rewrite the macro's steps: SET_KEY 72, SET_ADSR, then START_SAMPLE
        let mut steps = Vec::new();
        for w in [
            (72u32 << 8) | 0x19,
            (5u32 << 8) | 0x0C,
            (0x100u32 << 8) | mx::OP_START_SAMPLE,
        ] {
            steps.extend_from_slice(&w.to_be_bytes());
            steps.extend_from_slice(&0u32.to_be_bytes());
        }
        bank.data = steps.clone();
        bank.macros = HashMap::from([(2u16, (0usize, steps.len()))]);
        bank.curves = HashMap::from([(5u16, [100, 200, 2048, 400])]);
        let fixed = zone(&bank, 2, &index, 20, 40, 7, 0.5, 127)
            .unwrap()
            .unwrap();
        assert_eq!(fixed.scale, 0); // the played key no longer moves the pitch
        assert_eq!(fixed.coarse, 72 - s_base); // and the transpose does not either
        assert_eq!(fixed.pan, 500);
        assert_eq!(fixed.atten, cb(f64::from(player::gain(0.5))));
        let g: HashMap<u16, u16> = fixed.generators().into_iter().collect();
        assert_eq!(g[&KEY_RANGE], 20 | (40 << 8));
        assert_eq!(g[&ATTACK], (tc(0.1) & 0xFFFF) as u16);
        // half the amplitude is 6 dB down, so 100 dB take 16.6 times as long
        assert_eq!(g[&DECAY], tc(0.2 * 100.0 / 6.0206) as u16);
        assert_eq!(g[&SUSTAIN], cb(0.5) as u16);
        assert_eq!(g[&RELEASE], tc(f64::MAX) as u16); // nothing ends it with the note
        assert_eq!(fixed.generators().last().unwrap().0, SAMPLE_ID);
    }

    #[test]
    fn timecents_and_centibels() {
        assert_eq!(tc(1.0), 0);
        assert_eq!(tc(2.0), 1200);
        assert_eq!(tc(0.5), -1200);
        assert_eq!(tc(0.0), -12000); // the floor, not an error
        assert_eq!(cb(1.0), 0);
        assert_eq!(cb(0.0), 1440);
        assert_eq!(cb(0.5), 60); // half the amplitude is 6 dB down
    }

    #[test]
    fn song_group_uses_the_page_tables() {
        // A song group has no FX table; its presets come from the page tables,
        // drums landing in bank 128 the way General MIDI players expect.
        let data = synthetic_group(&[vec![1; 14]]);
        let mut bank = Bank::new(&data).unwrap();
        bank.typ = 0;
        bank.pages = std::collections::BTreeMap::from([(0u8, 0x200u16), (5, 0x200)]);
        bank.drum_pages = std::collections::BTreeMap::from([(3u8, 0x200u16)]);
        let index = HashMap::from([(0x100u16, (0i64, false))]);
        let got: Vec<(i64, i64, String)> = presets(&bank, &index)
            .unwrap()
            .into_iter()
            .map(|p| (p.bank, p.num, p.name))
            .collect();
        assert_eq!(
            got,
            vec![
                (0, 0, "0 soft lead, like a flute".to_string()),
                (0, 5, "5 bass".to_string()),
                (128, 3, "3 drum kit".to_string()),
            ]
        );
    }

    #[test]
    fn group_without_presets_still_maps_its_samples() {
        let data = synthetic_group(&[vec![1; 14], vec![2; 14]]);
        let mut bank = Bank::new(&data).unwrap();
        bank.group.sfx.clear();
        let index = HashMap::from([(0x100u16, (0i64, false)), (0x101u16, (1i64, true))]);
        let got = presets(&bank, &index).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].name, "Samples 1-2");
        let zs: Vec<(i64, i64, i64)> = got[0]
            .zones
            .iter()
            .map(|z| (z.lo, z.hi, z.sample))
            .collect();
        assert_eq!(zs, vec![(0, 0, 0), (1, 1, 1)]);
    }
}
