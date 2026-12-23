//! New MusyX sound groups, made from sound files for a mod (see [`crate::added`]).
//!
//! The parts are described in [`crate::musyx`]. Each sound gets one sample, one macro that
//! plays it and one sound effect, which all have the same number. The macros are the ones most
//! of the game's own sounds have.

use std::path::Path;

use anyhow::{bail, Context, Result};

use crate::music::audioin;
use crate::music::dtkadpcm::resample;
use crate::soundedit::{self, Loop, RawSample};

/// The rate the console mixes at. More than that in a sound only takes memory.
pub const MIX_RATE: u32 = 32000;
/// The key a sound plays at as it was recorded.
const KEY: u8 = 60;

/// A sound file: left, right, rate, and the loop it names.
pub struct Sound {
    pub left: Vec<i32>,
    pub right: Vec<i32>,
    pub rate: u32,
    pub repeat: Loop,
}

/// One channel, as a sample holds it.
#[derive(Debug, Clone, PartialEq)]
pub struct Mono {
    pub pcm: Vec<i16>,
    pub rate: u32,
    pub repeat: Loop,
}

/// Reads a sound file.
pub fn load(path: &Path) -> Result<Sound> {
    let (left, right, rate) = match audioin::load(path) {
        Ok(s) => s,
        Err(e) => bail!("{}", e.0),
    };
    if rate == 0 {
        bail!("the file has no sample rate");
    }
    let repeat = if audioin::is_wav(path) {
        soundedit::wav_loop(&std::fs::read(path)?)
    } else {
        None
    };
    Ok(Sound {
        left,
        right,
        rate,
        repeat,
    })
}

impl Sound {
    /// Both channels as one.
    pub fn mixed(&self) -> Vec<i32> {
        let both = self.left.iter().zip(&self.right);
        both.map(|(l, r)| (l + r).div_euclid(2)).collect()
    }

    /// The sound as one channel, at no more than the console's rate.
    pub fn mono(&self) -> Result<Mono> {
        let rate = self.rate.min(MIX_RATE);
        let pcm = channel(&self.mixed(), self.rate, rate)?;
        let repeat = self
            .repeat
            .and_then(|l| scaled(l, self.rate, rate, pcm.len()));
        Ok(Mono { pcm, rate, repeat })
    }
}

/// One channel at the rate asked for.
pub fn channel(samples: &[i32], from: u32, to: u32) -> Result<Vec<i16>> {
    Ok(resample(samples, from, to)?
        .into_iter()
        .map(|v| v.clamp(-32768, 32767) as i16)
        .collect())
}

/// A loop moved to another rate, kept inside the sound.
pub fn scaled((start, len): (usize, usize), from: u32, to: u32, n: usize) -> Loop {
    let at = |v: usize| (v as f64 * f64::from(to) / f64::from(from)).round() as usize;
    let end = at(start + len).min(n);
    let start = at(start);
    (start < end).then(|| (start, end - start))
}

impl Mono {
    pub fn sample(&self) -> Result<RawSample> {
        soundedit::sample(&self.pcm, self.rate, self.repeat, KEY)
    }

    /// A WAV file of it, with its loop.
    pub fn wav(&self) -> Result<Vec<u8>> {
        let mut data = Vec::with_capacity(self.pcm.len() * 2);
        self.pcm.iter().for_each(|s| data.extend(s.to_le_bytes()));
        let mut chunks = Vec::new();
        let mut chunk = |id: &[u8; 4], body: &[u8]| -> Result<()> {
            chunks.extend(id);
            chunks.extend(u32::try_from(body.len())?.to_le_bytes());
            chunks.extend(body);
            Ok(())
        };
        let mut format = Vec::new();
        format.extend([1u16, 1].map(u16::to_le_bytes).concat());
        format.extend([self.rate, self.rate * 2].map(u32::to_le_bytes).concat());
        format.extend([2u16, 16].map(u16::to_le_bytes).concat());
        chunk(b"fmt ", &format)?;
        if let Some((start, len)) = self.repeat {
            let mut words = [0u32; 15];
            words[2] = 1_000_000_000 / self.rate;
            words[3] = u32::from(KEY);
            words[7] = 1;
            (words[11], words[12]) = (start as u32, (start + len - 1) as u32);
            chunk(b"smpl", &words.map(u32::to_le_bytes).concat())?;
        }
        chunk(b"data", &data)?;
        let mut out = b"RIFF".to_vec();
        out.extend(u32::try_from(chunks.len() + 4)?.to_le_bytes());
        out.extend(b"WAVE");
        out.extend(chunks);
        Ok(out)
    }
}

/// What a sound's macro does after it starts the sample: wait for its end.
const ONCE: [[u32; 2]; 3] = [[0x0100_0007, 0xFFFF_0000], [0x31, 0], [0, 0]];
/// The same for a sound that repeats: wait until the code stops it, then let it end.
const REPEATS: [[u32; 2]; 7] = [
    [0x0100_0107, 0xFFFF_0000],
    [0x8AD0_0030, 0],
    [0x12, 0],
    [0x0100_0007, 0x03E8_0000],
    [0x38, 0x03E8],
    [0x0100_0007, 0x03E8_0000],
    [0, 0],
];

fn steps(id: u16, repeats: bool) -> Vec<[u32; 2]> {
    let mut s = vec![[0x38, 0x0010_7AC0]];
    if !repeats {
        s.push([u32::from(KEY) << 8 | 0x19, 0x100]);
    }
    s.push([u32::from(id) << 8 | 0x10, 0]);
    s.extend(if repeats { &REPEATS[..] } else { &ONCE[..] });
    s
}

/// A group file with one sound effect per sample. The first has the number `first`, and the
/// others follow it.
pub fn build(group: u16, first: u16, samples: &[RawSample]) -> Result<Vec<u8>> {
    if samples.is_empty() {
        bail!("a sound group needs a sound");
    }
    let count = u16::try_from(samples.len())?;
    let last = first.checked_add(count - 1).context("too many sounds")?;
    let ids = || first..=last;

    // the lists of what the group has: macros and samples, then no curves, keymaps or layers
    let mut lists: Vec<u8> = Vec::new();
    let mut at = [0u32; 5];
    for (i, a) in at.iter_mut().enumerate() {
        *a = 0x28 + lists.len() as u32;
        if i < 2 {
            ids().for_each(|id| lists.extend(id.to_be_bytes()));
        }
        lists.extend([0xFF; 2]);
    }
    lists.resize(lists.len().next_multiple_of(4), 0);
    let table = 0x28 + lists.len() as u32;
    lists.extend([count, 0].map(u16::to_be_bytes).concat());
    for id in ids() {
        lists.extend([id, id].map(u16::to_be_bytes).concat());
        // voices at once, priority, volume, pan, key, and a byte the engine fills in
        lists.extend([2, 0x28, 0x7F, 0x40, KEY, 0]);
    }
    lists.resize(lists.len().next_multiple_of(4), 0);
    let mut project = Vec::new();
    let next = 0x28 + lists.len() as u32;
    let head = [next, u32::from(group) << 16 | 1];
    let words = head.into_iter().chain(at).chain([table, 0, 0]);
    words.for_each(|w| project.extend(w.to_be_bytes()));
    project.extend(lists);
    project.extend([0xFF; 4]);

    let mut pool = [0x10u32, 0, 0, 0].map(u32::to_be_bytes).concat();
    for (id, s) in ids().zip(samples) {
        let steps = steps(id, s.loops());
        let words = [8 + steps.len() as u32 * 8, u32::from(id) << 16];
        let words = words.into_iter().chain(steps.into_iter().flatten());
        words.for_each(|w| pool.extend(w.to_be_bytes()));
    }
    pool.extend([0xFF; 4]);

    let (dir, data) = soundedit::directory(ids().zip(samples))?;
    let mut out = vec![0; 0x20];
    for (i, s) in [&project, &dir, &pool, &data].into_iter().enumerate() {
        let place = [out.len(), s.len()];
        for (j, v) in place.into_iter().enumerate() {
            out[i * 8 + j * 4..][..4].copy_from_slice(&u32::try_from(v)?.to_be_bytes());
        }
        out.extend(s);
        out.resize(out.len().next_multiple_of(0x20), 0);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::musyx;

    fn tone(n: usize, rate: u32, repeat: Loop) -> Mono {
        let pcm = (0..n).map(|i| ((i as f64 * 0.1).sin() * 8000.0) as i16);
        Mono {
            pcm: pcm.collect(),
            rate,
            repeat,
        }
    }

    #[test]
    fn a_new_group_reads_as_one() {
        let sounds = [
            tone(3000, 22050, None),
            tone(4000, 32000, Some((1000, 2500))),
            tone(5, 8000, None),
        ];
        let samples: Vec<_> = sounds.iter().map(|s| s.sample().unwrap()).collect();
        let data = build(100, 0x1000, &samples).unwrap();
        let g = musyx::parse_group(&data).unwrap().unwrap();
        assert_eq!((g.id, g.typ, g.sfx.len()), (100, 1, 3));
        for (i, (fx, s)) in g.sfx.iter().zip(&g.samples).enumerate() {
            let id = 0x1000 + i as u16;
            assert_eq!((fx.id, fx.macro_id, s.id), (id, id, id));
            assert_eq!(fx.samples, [id]);
            assert_eq!((s.rate, s.base_note), (sounds[i].rate, 60));
            let pcm = musyx::decode(&data, &g, s, None).unwrap();
            let got = pcm.chunks(2).map(|b| i16::from_le_bytes([b[0], b[1]]));
            assert!(got.zip(&sounds[i].pcm).all(|(a, b)| a.abs_diff(*b) < 400));
        }
        assert_eq!((g.samples[1].loop_start, g.samples[1].count), (1000, 3500));
        // the sound editor's reader finds the same samples
        let read = soundedit::samples(&data).unwrap();
        assert!(read.values().eq(&samples));
        assert!(build(100, 0x1000, &[]).is_err());
        assert!(build(100, 0xFFFF, &samples).is_err());
    }

    #[test]
    fn a_wav_keeps_its_loop() {
        let path = std::env::temp_dir().join(format!("mssb-mono-{}.wav", std::process::id()));
        for s in [tone(900, 32000, Some((100, 700))), tone(33, 8000, None)] {
            std::fs::write(&path, s.wav().unwrap()).unwrap();
            assert_eq!(load(&path).unwrap().mono().unwrap(), s);
        }
        let high = tone(4800, 48000, Some((480, 4320)));
        std::fs::write(&path, high.wav().unwrap()).unwrap();
        let s = load(&path).unwrap().mono().unwrap();
        assert_eq!((s.rate, s.repeat), (32000, Some((320, 2880))));
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_loop_follows_the_rate() {
        assert_eq!(scaled((441, 4410), 44100, 32000, 9999), Some((320, 3200)));
        // never past the end, and gone when nothing is left of it
        assert_eq!(scaled((100, 900), 8000, 8000, 950), Some((100, 850)));
        assert_eq!(scaled((100, 900), 8000, 8000, 80), None);
    }
}
