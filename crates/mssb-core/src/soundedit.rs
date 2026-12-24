//! Replacing sounds in the MusyX groups.
//!
//! A sample is found by its id, and its group file holds a directory entry, an
//! ADPCM block and the data for it (see [`crate::musyx`]). [`with_samples`] writes
//! a group again around new samples: the data section holds the samples one after
//! another at 32-byte steps, in the directory's order.
//!
//! The same sample can be in several groups. The game keeps the first one it
//! loads, by id, so a replacement goes into every group that has that id.
//!
//! MusyX has 8 MB of audio memory for the samples of all loaded groups. When it is
//! full the engine plays whatever is at the start of it instead, without an
//! error, so [`check_memory`] refuses an edit that could fill it.

use std::collections::BTreeMap;

use anyhow::{anyhow, bail, Result};

use crate::chars::ID_VOICE_GROUP;
use crate::dspenc;
use crate::edit::edit_error;
use crate::musyx::{bytes_at, sections, u16_at, u32_at};

const DIR_ENTRY: usize = 0x20;
const ADPCM_BLOCK: usize = 0x28;
const ALIGN: usize = 32;
/// The engine keeps a sample's length in 24 bits.
const MAX_SAMPLES: usize = 0x00FF_FFFF;
/// MusyX's audio memory (`gameSndConfig`), less the zeros it keeps at its start.
const AUDIO_MEMORY: u64 = 0x80_0000 - 0x500;
/// How much a group file can grow. The whole file is in main memory while it
/// loads, and how much is free there isn't known.
const MAX_GROWTH: usize = 512 * 1024;

/// A sample as a group file holds it.
#[derive(Debug, Clone, PartialEq)]
pub struct RawSample {
    /// Base note and rate, length, loop start, loop length.
    fields: [u32; 4],
    adpcm: [u8; ADPCM_BLOCK],
    data: Vec<u8>,
}

impl RawSample {
    pub fn rate(&self) -> u32 {
        self.fields[0] & 0x00FF_FFFF
    }

    pub fn loops(&self) -> bool {
        self.fields[3] != 0
    }
}

/// Where a new sample repeats, in samples: start and length.
pub type Loop = Option<(usize, usize)>;

/// One directory entry: its id, and where its parts are in the file.
struct Slot {
    id: u16,
    at: usize,
    adpcm: usize,
    data: usize,
    len: usize,
}

fn padded(n: usize) -> usize {
    n.div_ceil(ALIGN) * ALIGN
}

fn bytes_of(samples: u32) -> usize {
    (samples & 0x00FF_FFFF).div_ceil(14) as usize * 8
}

fn slots(group: &[u8]) -> Result<Vec<Slot>> {
    let p = sections(group).ok_or_else(|| anyhow!("not a sound group"))?;
    let (dir, dir_len) = (p[1].0 as usize, p[1].1 as usize);
    let data = p[3].0 as usize;
    let mut out = Vec::new();
    let mut at = dir;
    loop {
        let id = u16_at(group, at)?;
        if id == 0xFFFF {
            return Ok(out);
        }
        if at + DIR_ENTRY > dir + dir_len {
            bail!("the group's list of samples has no end");
        }
        out.push(Slot {
            id,
            at,
            adpcm: dir + u32_at(group, at + 28)? as usize,
            data: data + u32_at(group, at + 4)? as usize,
            len: bytes_of(u32_at(group, at + 16)?),
        });
        at += DIR_ENTRY;
    }
}

fn read(group: &[u8], s: &Slot) -> Result<RawSample> {
    let data = group
        .get(s.data..s.data + s.len)
        .ok_or_else(|| anyhow!("sample {} runs past the end of its group", s.id))?;
    let mut fields = [0; 4];
    for (i, f) in fields.iter_mut().enumerate() {
        *f = u32_at(group, s.at + 12 + i * 4)?;
    }
    Ok(RawSample {
        fields,
        adpcm: bytes_at(group, s.adpcm)?,
        data: data.to_vec(),
    })
}

/// Every sample of the group, by id.
pub fn samples(group: &[u8]) -> Result<BTreeMap<u16, RawSample>> {
    slots(group)?
        .iter()
        .map(|s| Ok((s.id, read(group, s)?)))
        .collect()
}

/// The group with the samples in `new` put in place of those with their ids.
pub fn with_samples(group: &[u8], new: &BTreeMap<u16, RawSample>) -> Result<Vec<u8>> {
    let all = slots(group)?;
    if let Some(id) = new.keys().find(|id| !all.iter().any(|s| s.id == **id)) {
        bail!("the group has no sample {id}");
    }
    let start = sections(group).map_or(0, |p| p[3].0 as usize);
    let mut out = group[..start].to_vec();
    for s in &all {
        let old;
        let sample = match new.get(&s.id) {
            Some(n) => n,
            None => {
                old = read(group, s)?;
                &old
            }
        };
        let offset = u32::try_from(out.len() - start)?;
        out[s.at + 4..s.at + 8].copy_from_slice(&offset.to_be_bytes());
        for (i, f) in sample.fields.iter().enumerate() {
            out[s.at + 12 + i * 4..s.at + 16 + i * 4].copy_from_slice(&f.to_be_bytes());
        }
        out[s.adpcm..s.adpcm + ADPCM_BLOCK].copy_from_slice(&sample.adpcm);
        out.extend_from_slice(&sample.data);
        out.resize(start + padded(out.len() - start), 0);
    }
    let size = u32::try_from(out.len() - start)?;
    out[28..32].copy_from_slice(&size.to_be_bytes());
    Ok(out)
}

/// The directory of new samples, by id in rising order, and the data it points into.
pub fn directory<'a>(
    samples: impl Iterator<Item = (u16, &'a RawSample)>,
) -> Result<(Vec<u8>, Vec<u8>)> {
    let samples: Vec<_> = samples.collect();
    let table = samples.len() * DIR_ENTRY + 4;
    let (mut dir, mut blocks, mut data) = (Vec::new(), Vec::new(), Vec::new());
    for (id, s) in samples {
        let offset = u32::try_from(data.len())?;
        let block = u32::try_from(table + blocks.len())?;
        let words = [u32::from(id) << 16, offset, 0].into_iter();
        let words = words.chain(s.fields).chain([block]);
        words.for_each(|w| dir.extend(w.to_be_bytes()));
        blocks.extend(s.adpcm);
        data.extend(&s.data);
        data.resize(padded(data.len()), 0);
    }
    dir.extend([0xFF; 4]);
    dir.extend(blocks);
    Ok((dir, data))
}

/// A sample from sound, with the base note of the one it stands in for.
pub fn new_sample(pcm: &[i16], rate: u32, repeat: Loop, old: &RawSample) -> Result<RawSample> {
    sample(pcm, rate, repeat, (old.fields[0] >> 24) as u8)
}

/// A sample from sound. `note` is the key it plays at as it is.
pub fn sample(pcm: &[i16], rate: u32, repeat: Loop, note: u8) -> Result<RawSample> {
    if pcm.is_empty() {
        return edit_error("the file has no sound in it");
    }
    if pcm.len() > MAX_SAMPLES || rate > 0x00FF_FFFF {
        return edit_error("the sound is too long");
    }
    // the hardware stops at the end of a loop, so what follows it is left out
    let pcm = match repeat {
        Some((start, len)) if len == 0 || start + len > pcm.len() => {
            return edit_error("the loop is outside the sound");
        }
        Some((start, len)) => &pcm[..start + len],
        None => pcm,
    };
    let e = dspenc::encode(pcm);
    let mut adpcm = [0u8; ADPCM_BLOCK];
    adpcm[..2].copy_from_slice(&8u16.to_be_bytes());
    adpcm[2] = e.frames[0];
    if let Some((start, _)) = repeat {
        // what the decoder holds when it gets to the loop: the frame's head, and the
        // two samples before it, the earlier one first
        let before = |n: usize| start.checked_sub(n).map_or(0, |i| e.decoded[i]);
        adpcm[3] = e.frames[start / 14 * 8];
        adpcm[4..6].copy_from_slice(&before(2).to_be_bytes());
        adpcm[6..8].copy_from_slice(&before(1).to_be_bytes());
    }
    for (i, c) in e.coefs.iter().enumerate() {
        adpcm[8 + i * 2..10 + i * 2].copy_from_slice(&c.to_be_bytes());
    }
    let (start, len) = repeat.unwrap_or((0, 0));
    Ok(RawSample {
        fields: [
            u32::from(note) << 24 | rate,
            pcm.len() as u32,
            start as u32,
            len as u32,
        ],
        adpcm,
        data: e.frames,
    })
}

/// The loop a WAV file's `smpl` chunk names: start and length, at the file's rate.
pub fn wav_loop(file: &[u8]) -> Loop {
    if file.get(..4)? != b"RIFF" || file.get(8..12)? != b"WAVE" {
        return None;
    }
    let word = |at: usize| {
        let b = file.get(at..at + 4)?;
        Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
    };
    let mut at = 12usize;
    loop {
        let size = word(at + 4)?;
        if &file[at..at + 4] == b"smpl" && size >= 60 {
            if word(at + 8 + 28)? == 0 {
                return None;
            }
            let (start, end) = (word(at + 8 + 44)?, word(at + 8 + 48)?);
            // the end is the last sample played
            return Some((start, end.checked_sub(start)? + 1));
        }
        at = at.checked_add(8 + size + size % 2)?;
    }
}

/// What a group file takes of audio memory, and the groups it holds.
#[derive(Debug, Clone, PartialEq)]
pub struct Use {
    ids: Vec<u16>,
    audio: u64,
    size: usize,
}

impl Use {
    /// Bytes of audio memory.
    pub fn audio(&self) -> u64 {
        self.audio
    }
}

pub fn memory_use(group: &[u8]) -> Result<Use> {
    let p = sections(group).ok_or_else(|| anyhow!("not a sound group"))?;
    let (project, end) = (p[0].0 as usize, (p[0].0 + p[0].1) as usize);
    let mut ids = Vec::new();
    let mut at = project;
    // each group says where the next one is; the list ends with 0xFFFFFFFF
    while at + 8 <= end {
        let next = u32_at(group, at)?;
        if next == 0xFFFF_FFFF {
            break;
        }
        ids.push(u16_at(group, at + 4)?);
        let to = project + next as usize;
        if to <= at {
            break;
        }
        at = to;
    }
    Ok(Use {
        ids,
        audio: slots(group)?.iter().map(|s| padded(s.len) as u64).sum(),
        size: group.len(),
    })
}

/// The groups that can be loaded together at the worst: always, and the most
/// expensive few of a set. From the decomp's `match_loading.c`,
/// `sound_bank_loading.c` and `menu_sound.c`.
struct Scene {
    name: &'static str,
    always: &'static [u16],
    /// (how many, of which)
    some: &'static [(usize, &'static [u16])],
    voices: usize,
}

const STADIUMS: &[u16] = &[42, 43, 44, 52, 2, 1];
const SCENES: [Scene; 4] = [
    Scene {
        // both teams' voices, one group per player
        name: "a match",
        always: &[30, 29],
        some: &[(1, STADIUMS)],
        voices: 18,
    },
    Scene {
        name: "a minigame",
        always: &[30, 29],
        some: &[(1, &[6, 51])],
        voices: 4,
    },
    Scene {
        name: "practice",
        always: &[30, 54, 32],
        some: &[(1, STADIUMS)],
        voices: 3,
    },
    Scene {
        name: "the menus",
        always: &[30, 32],
        some: &[(1, &[0, 31, 49, 53])],
        voices: 0,
    },
];

fn scene_use(scene: &Scene, files: &[Use]) -> u64 {
    let of = |ids: &[u16]| -> Vec<u64> {
        let mut v: Vec<u64> = files
            .iter()
            .filter(|f| f.ids.iter().any(|i| ids.contains(i)))
            .map(|f| f.audio)
            .collect();
        v.sort_unstable_by(|a, b| b.cmp(a));
        v
    };
    let voices = ID_VOICE_GROUP.map(u16::from);
    of(scene.always).iter().sum::<u64>()
        + scene
            .some
            .iter()
            .map(|(n, ids)| of(ids).iter().take(*n).sum::<u64>())
            .sum::<u64>()
        + of(&voices).iter().take(scene.voices).sum::<u64>()
}

/// How much audio memory is left when the fullest scene has loaded its groups, and which
/// scene that is.
pub fn memory_left(files: &[Use]) -> (u64, &'static str) {
    let all = SCENES.iter().map(|s| (scene_use(s, files), s.name));
    let (used, name) = all.max().unwrap_or_default();
    (AUDIO_MEMORY.saturating_sub(used), name)
}

/// Refuses a change that could fill the audio memory. `before` and `after` are
/// all the game's groups in the same order, `original` those of the unmodified game.
/// `restoring` when it puts original sounds back.
pub fn check_memory(
    original: &[Use],
    before: &[Use],
    after: &[Use],
    restoring: bool,
) -> Result<()> {
    for (o, a) in original.iter().zip(after) {
        if a.size > o.size + MAX_GROWTH {
            return edit_error(format!(
                "the sound group would be {} KB larger than the original, and {} KB is the most \
                 it can grow: use a shorter sound or a lower rate",
                (a.size - o.size).div_ceil(1024),
                MAX_GROWTH / 1024
            ));
        }
    }
    for scene in &SCENES {
        let (was, now) = (scene_use(scene, before), scene_use(scene, after));
        if now > AUDIO_MEMORY && now > was {
            let how = if restoring {
                "the original takes more room than your sound, and other replaced sounds use \
                 that room now. Restore or shorten one of those first"
            } else {
                "use a shorter sound or a lower rate, or restore other replaced sounds first"
            };
            return edit_error(format!(
                "the game's audio memory would be {} KB too small for {}: {how}",
                (now - AUDIO_MEMORY).div_ceil(1024),
                scene.name
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::musyx;

    /// A group of three samples, laid out as the game's are.
    fn group() -> Vec<u8> {
        let project = {
            let mut p = Vec::new();
            for v in [0x24u32, 30 << 16 | 1, 0x20, 0x20, 0x20, 0x20, 0x20, 0x20] {
                p.extend(v.to_be_bytes());
            }
            p.extend([0xFF; 4]); // the empty id lists
            p.extend([0xFF; 4]); // the end of the groups
            p
        };
        let ids = [3u16, 5, 9];
        let table = ids.len() * DIR_ENTRY + 4;
        let mut dir = Vec::new();
        let mut data = Vec::new();
        for (i, id) in ids.iter().enumerate() {
            let count = 100 * (i as u32 + 1);
            dir.extend(id.to_be_bytes());
            dir.extend([0; 2]);
            dir.extend((data.len() as u32).to_be_bytes());
            dir.extend([0; 4]);
            dir.extend((60u32 << 24 | 32000).to_be_bytes());
            dir.extend(count.to_be_bytes());
            dir.extend([0; 8]);
            dir.extend(((table + i * ADPCM_BLOCK) as u32).to_be_bytes());
            data.extend(vec![0x10 + i as u8; bytes_of(count)]);
            data.resize(padded(data.len()), 0);
        }
        dir.extend([0xFF, 0xFF, 0, 0]);
        for i in 0..ids.len() {
            dir.extend([0, 8, 0x10 + i as u8, 0]);
            dir.extend([0; 36]);
        }
        let pool = [0u8; 16];
        let mut out = Vec::new();
        let mut at = 0x20;
        for s in [&project[..], &dir, &pool, &data] {
            out.extend((at as u32).to_be_bytes());
            out.extend((s.len() as u32).to_be_bytes());
            at += s.len();
        }
        for s in [&project[..], &dir, &pool, &data] {
            out.extend(s);
        }
        out
    }

    fn tone(n: usize) -> Vec<i16> {
        (0..n)
            .map(|i| ((i as f64 * 0.1).sin() * 8000.0) as i16)
            .collect()
    }

    #[test]
    fn writing_it_again_changes_nothing() {
        let g = group();
        assert_eq!(with_samples(&g, &BTreeMap::new()).unwrap(), g);
        assert_eq!(with_samples(&g, &samples(&g).unwrap()).unwrap(), g);
        assert_eq!(memory_use(&g).unwrap().ids, [30]);
        assert_eq!(memory_use(&g).unwrap().audio, 64 + 128 + 192);
    }

    #[test]
    fn a_new_sample_leaves_the_others_alone() {
        let g = group();
        let old = samples(&g).unwrap();
        let new = new_sample(&tone(3000), 22050, Some((1000, 1500)), &old[&5]).unwrap();
        let out = with_samples(&g, &BTreeMap::from([(5, new.clone())])).unwrap();
        let now = samples(&out).unwrap();
        assert_eq!((&now[&3], &now[&9]), (&old[&3], &old[&9]));
        assert_eq!(now[&5], new);
        // and it reads as a group, with the sound in it
        let parsed = musyx::parse_group(&out).unwrap().unwrap();
        let s = parsed.sample(5).unwrap();
        assert_eq!((s.rate, s.base_note, s.count), (22050, 60, 2500));
        assert_eq!((s.loop_start, s.loop_length), (1000, 1500));
        let pcm: Vec<i16> = musyx::decode(&out, &parsed, s, None)
            .unwrap()
            .chunks(2)
            .map(|b| i16::from_le_bytes([b[0], b[1]]))
            .collect();
        assert!(pcm.iter().zip(tone(2500)).all(|(a, b)| a.abs_diff(b) < 400));
        // the state at the loop is what the decoder has there
        let block = &new.adpcm;
        assert_eq!(block[4..6], pcm[998].to_be_bytes());
        assert_eq!(block[6..8], pcm[999].to_be_bytes());
        assert_eq!(block[3], new.data[1000 / 14 * 8]);
        // putting the old one back gives the old file
        let back = with_samples(&out, &BTreeMap::from([(5, old[&5].clone())])).unwrap();
        assert_eq!(back, g);
        assert!(with_samples(&g, &BTreeMap::from([(4, new)])).is_err());
    }

    #[test]
    fn a_wav_can_name_its_loop() {
        let mut w = b"RIFF\0\0\0\0WAVEodd \x01\0\0\0x\0smpl".to_vec();
        w.extend(60u32.to_le_bytes());
        let mut words = [0u32; 15];
        (words[7], words[11], words[12]) = (1, 10, 109);
        words.iter().for_each(|v| w.extend(v.to_le_bytes()));
        assert_eq!(wav_loop(&w), Some((10, 100)));
        assert_eq!(wav_loop(&w[..60]), None);
        assert_eq!(wav_loop(b"RIFF\0\0\0\0WAVE"), None);
        assert_eq!(wav_loop(b"ID3"), None);
    }

    #[test]
    fn audio_memory_can_not_be_filled() {
        let file = |ids: &[u16], audio: u64| Use {
            ids: ids.to_vec(),
            audio,
            size: audio as usize,
        };
        let mut files: Vec<Use> = ID_VOICE_GROUP
            .iter()
            .map(|&v| file(&[u16::from(v)], 150_000))
            .collect();
        files.push(file(&[30], 200_000));
        files.push(file(&[28, 29], 4_200_000));
        files.push(file(&[42], 300_000));
        // 7.4 MB in a match
        let with = |i: usize, more: u64| {
            let mut v = files.clone();
            v[i].audio += more;
            v[i].size += more as usize;
            v
        };
        assert!(check_memory(&files, &files, &with(0, 400_000), false).is_ok());
        let e = check_memory(&files, &files, &with(0, 600_000), false).unwrap_err();
        assert!(e.to_string().contains("can grow"), "{e}");
        let half = with(0, 500_000);
        let mut more = half.clone();
        more[33].audio += 500_000;
        more[33].size += 500_000;
        let e = check_memory(&files, &half, &more, true).unwrap_err();
        assert!(e.to_string().contains("Restore or shorten"), "{e}");
        let e = check_memory(&files, &half, &more, false).unwrap_err();
        assert!(e.to_string().contains("a match"), "{e}");
        // making things smaller is always allowed
        assert!(check_memory(&files, &more, &half, false).is_ok());
    }
}
