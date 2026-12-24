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
//! `Bank` holds those tables, and `player` plays a song with them as the game does.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use anyhow::{anyhow, bail, Result};

use crate::dsp;
use crate::instruments::Instrument;
use crate::musyx::{self, bytes_at, u16_at, u32_at, Group, Sample};
use crate::player::{self, Start};
use crate::song::Song;

/// The envelope of a macro that sets none: attack s, decay s, sustain 0..1, release s.
pub const DEFAULT_ADSR: [f64; 4] = [0.0, 0.0, 1.0, 0.001];

/// A macro that a note starts.
pub(crate) struct Part {
    /// Where the macro's commands start and end.
    pub code: (usize, usize),
    pub key: i64,
    /// 0..127
    pub volume: i64,
    pub pan: i64,
}

/// The first sample of a macro, and how the macro plays it.
pub(crate) struct Found {
    pub sample: Sample,
    pub key: i64,
    /// Hundredths of a key.
    pub cents: i64,
    pub adsr: [f64; 4],
    /// The macro sets the key, so the note's doesn't matter.
    pub fixed: bool,
    /// The sample plays to its end, however short the note is.
    pub whole: bool,
    /// Of the sounds with the same number only the last one plays on. 0 is none.
    pub class: u8,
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
    /// attack ms, decay ms, sustain level / 4096, release ms
    pub(crate) curves: HashMap<u16, [u16; 4]>,
    /// setup id -> the 16 channels' (program, volume, pan, reverb, chorus)
    pub(crate) midisetup: HashMap<u16, [[u8; 5]; 16]>,
    pub(crate) keymaps: HashMap<u16, (usize, usize)>,
    pub(crate) layers: HashMap<u16, (usize, usize)>,
    pub(crate) samples: HashMap<u16, Sample>,
    pcm: HashMap<u16, Arc<Vec<f32>>>,
}

/// A curve's times in seconds and its sustain level as 0..1.
fn seconds([attack, decay, sustain, release]: [u16; 4]) -> [f64; 4] {
    let s = |ms: u16| f64::from(ms) / 1000.0;
    let level = f64::from(sustain.min(4096)) / 4096.0;
    [s(attack), s(decay), level, s(release.max(5))]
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
                curves.insert(cid, [le(0), le(2), le(4), le(6)]);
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

    /// What `program` plays: a macro, keymap or layer.
    pub(crate) fn page(&self, program: u8, drum: bool) -> Option<u16> {
        let table = if drum { &self.drum_pages } else { &self.pages };
        table.get(&program).copied()
    }

    /// The macros that `id` starts for a note: a macro is one itself, a keymap has one for each
    /// key and a layer some for each range of keys.
    pub(crate) fn parts(&self, id: u16, note: Part, depth: u32, out: &mut Vec<Part>) -> Result<()> {
        let Part {
            key, volume, pan, ..
        } = note;
        let part = |transpose: u8, volume: i64, own: u8| Part {
            code: (0, 0),
            key: (key + i64::from(transpose as i8)).clamp(0, 127),
            volume,
            pan: (pan + i64::from(own) - 64).clamp(0, 127),
        };
        match id >> 14 {
            _ if depth > 3 => {}
            0 => {
                if let Some(&code) = self.macros.get(&id) {
                    out.push(Part { code, ..note });
                }
            }
            1 => {
                let Some(&(a, b)) = self.keymaps.get(&id) else {
                    return Ok(());
                };
                let at = a + key as usize * 8;
                if at + 8 <= b {
                    let [m0, m1, transpose, own, ..] = bytes_at::<8>(&self.data, at)?;
                    let m = u16::from_be_bytes([m0, m1]);
                    if m != 0xFFFF {
                        self.parts(m, part(transpose, volume, own), depth + 1, out)?;
                    }
                }
            }
            _ => {
                let Some(&(a, b)) = self.layers.get(&id) else {
                    return Ok(());
                };
                let count = (u32_at(&self.data, a)? as usize).min((b - a) / 12);
                for i in 0..count {
                    let r = bytes_at::<9>(&self.data, a + 4 + i * 12)?;
                    let m = u16::from_be_bytes([r[0], r[1]]);
                    if m != 0xFFFF && (i64::from(r[2])..=i64::from(r[3])).contains(&key) {
                        let volume = volume * i64::from(r[5]) / 127;
                        self.parts(m, part(r[4], volume, r[8]), depth + 1, out)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Every instrument and drum kit of the songs.
    pub fn instruments(&self) -> Vec<Instrument> {
        let all = |t: &BTreeMap<u8, u16>, drums| -> Vec<Instrument> {
            let one = |&number| Instrument { number, drums };
            t.keys().map(one).collect()
        };
        let mut out = all(&self.pages, false);
        out.extend(all(&self.drum_pages, true));
        out
    }

    /// The macro commands that a note of `program` runs. Empty when it makes no sound.
    pub fn commands(&self, program: u8, key: u8, drum: bool) -> Result<Vec<u8>> {
        let mut parts = Vec::new();
        if let Some(id) = self.page(program, drum) {
            let note = Part {
                code: (0, 0),
                key: key.into(),
                volume: 127,
                pan: 64,
            };
            self.parts(id, note, 0, &mut parts)?;
        }
        let steps = |p: &Part| (p.code.0..p.code.1).step_by(8);
        let ops = parts
            .iter()
            .flat_map(steps)
            .filter_map(|q| self.data.get(q + 3));
        Ok(ops.map(|op| op & 0x7F).collect())
    }

    /// The first sample that a macro plays for `key`.
    pub(crate) fn macro_voice(&self, mid: u16, key: i64, depth: u32) -> Result<Option<Found>> {
        let Some(&(a, b)) = self.macros.get(&mid) else {
            return Ok(None);
        };
        if depth > 4 {
            return Ok(None);
        }
        let note = key;
        let (mut key, mut cents) = (key, 0);
        let mut adsr = DEFAULT_ADSR;
        let mut fixed = false;
        let mut class = 0;
        let mut q = a;
        while q < b {
            // the command's first word, highest byte first
            let [a3, a2, a1, op] = bytes_at::<4>(&self.data, q)?;
            let arg = u16::from_be_bytes([a2, a1]);
            match op & 0x7F {
                0 => return Ok(None),
                0x17 if a1 <= 127 => {
                    // RANDOM_KEY: between two keys
                    let around = bytes_at::<8>(&self.data, q)?[6] != 0;
                    if !around {
                        key = (i64::from(a1) + i64::from(a3)) / 2;
                        fixed = true;
                    }
                    cents = i64::from(a2 as i8);
                }
                0x18 => {
                    // ADD_KEY: to the key so far, or to the note's
                    if a3 != 0 {
                        key = note;
                        fixed = false;
                    }
                    key += i64::from(a1 as i8);
                    cents = i64::from(a2 as i8);
                }
                0x19 => {
                    // SET_KEY
                    key = i64::from(a1 & 0x7F);
                    cents = i64::from(a2 as i8);
                    fixed = true;
                }
                0x0C => {
                    // SET_ADSR (curve table id)
                    if let Some(c) = self.curves.get(&arg) {
                        adsr = seconds(*c);
                    }
                }
                0x59 => class = a1,
                0x10 => {
                    // START_SAMPLE
                    let Some(s) = self.samples.get(&arg) else {
                        return Ok(None);
                    };
                    return Ok(Some(Found {
                        sample: s.clone(),
                        key,
                        cents,
                        adsr,
                        fixed,
                        whole: !self.lets_go(q + 8, b)?,
                        class,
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

    /// Whether a macro waits for the end of the note in the commands from `at` on.
    fn lets_go(&self, at: usize, end: usize) -> Result<bool> {
        for q in (at..end).step_by(8) {
            let [_, _, a1, op] = bytes_at::<4>(&self.data, q)?;
            match op & 0x7F {
                0 => break,
                7 if a1 & 1 != 0 => return Ok(true),
                _ => {}
            }
        }
        Ok(false)
    }

    /// A sample's PCM as f32 in -1..1, decoded once and cached by sample id.
    pub fn pcm(&mut self, s: &Sample) -> Result<Arc<Vec<f32>>> {
        if !self.pcm.contains_key(&s.id) {
            let raw = musyx::decode(&self.data, &self.group, s, None)?;
            let arr: Vec<f32> = raw
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| f32::from(i16::from_le_bytes(*c)) / 32768.0)
                .collect();
            self.pcm.insert(s.id, Arc::new(arr));
        }
        self.pcm
            .get(&s.id)
            .cloned()
            .ok_or_else(|| anyhow!("sample {} vanished from the cache", s.id))
    }

    /// The instrument bank's parsed MusyX group.
    pub fn group(&self) -> &Group {
        &self.group
    }
}

/// Peak-normalise to 90% and write 16-bit stereo WAV.
fn to_wav(mix: &[[f32; 2]]) -> Result<Vec<u8>> {
    let peak = mix.iter().flatten().fold(0f32, |a, x| a.max(x.abs()));
    let scale = if peak == 0.0 { 0.0 } else { 0.9 / peak };
    let mut pcm = Vec::with_capacity(mix.len() * 4);
    for x in mix.iter().flatten() {
        pcm.extend_from_slice(&((x * scale * 32767.0) as i16).to_le_bytes());
    }
    dsp::wav(&pcm, player::RATE, 2)
}

/// The song as a stereo 16-bit WAV.
pub fn render(song: &Song, bank: &mut Bank, start: Start) -> Result<Vec<u8>> {
    to_wav(&player::play(song, bank, start)?)
}

/// Several songs played together, each repeated `loops` times back to back.
pub fn render_layered(songs: &[(Song, Start)], bank: &mut Bank, loops: i64) -> Result<Vec<u8>> {
    let mut mix: Vec<[f32; 2]> = Vec::new();
    for (song, start) in songs {
        let pcm = player::play(song, bank, *start)?;
        let body = (song.seconds() * f64::from(player::RATE)) as usize;
        for n in 0..loops.max(1) as usize {
            let at = n * body;
            if mix.len() < at + pcm.len() {
                mix.resize(at + pcm.len(), [0.0; 2]);
            }
            for (m, x) in mix[at..].iter_mut().zip(&pcm) {
                m[0] += x[0];
                m[1] += x[1];
            }
        }
    }
    if mix.is_empty() {
        bail!("no songs to render");
    }
    to_wav(&mix)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::musyx::tests::synthetic_group;

    #[test]
    fn bank_of_an_sfx_group_has_no_pages() {
        // a synthetic group is an sfx group, so the bank has no page tables
        let data = synthetic_group(&[vec![5; 28]]);
        let bank = Bank::new(&data).unwrap();
        assert!(bank.pages.is_empty());
        assert!(bank.commands(0, 60, false).unwrap().is_empty());
        assert_eq!(bank.samples.len(), 1);
    }
}
