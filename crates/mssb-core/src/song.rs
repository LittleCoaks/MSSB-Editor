//! Port of zzzzdat/song.py.
//!
//! MusyX sequenced songs (the menu, jingle and results music) and MIDI export.
//!
//! The game's sequenced music lives in two files referenced from game.rel: a
//! container whose sections are 19 song arrangements, and a one-song container.
//! `sndSeqPlayEx` plays them on the instrument bank (MusyX group 31). The
//! arrangement layout is the one `seqStartPlay` in the decomp's seq.c parses,
//! an older MusyX version without the loop-point table:
//!
//! ```text
//!     ARR     0x00 u32 tTab      track table: 64 x u32 offset of a TENTRY list (0 = unused)
//!             0x04 u32 pTab      pattern table: u32 offsets, one per pattern
//!             0x08 u32 tmTab     MIDI channel per track (u8 x 64, 0xFF = none)
//!             0x0C u32 mTrack    tempo track: {u32 time, u32 bpm} until time 0xFFFFFFFF (0 = constant)
//!             0x10 u32 info      bits 0..27 bpm (<<10 when bit 30 set), bit 31 = track sections used
//!             0x14 u32 tsTab
//!     TENTRY  (0xC) u32 time, u8 prgChange (0xFF none), u8 velocity (0xFF none), u8 res[2],
//!             u16 pattern (0xFFFF ends the track, 0xFFFE loops), s8 transpose, s8 velocityAdd
//!     pattern u32 pitchBendStream, u32 modulationStream, then events:
//!             u16 dt, u8 key, u8 velocity            (4 bytes) when key & 0x80:
//!                 velocity 0    -> program change key & 0x7F
//!                 velocity 1    -> controller 0x82 (MusyX)
//!                 velocity&0x80 -> controller (velocity & 0x7F) = key & 0x7F
//!             u16 dt, u8 0, u8 0                     (4 bytes) rest
//!             u16 dt, u8 key, u8 velocity, u16 len   (6 bytes) note
//!             key 0xFF, velocity 0xFF ends the pattern
//!     Times are ticks (384 per quarter note, judging by the note lengths);
//!     each event's time is a delta from the previous event in the pattern.
//! ```
//!
//! All offsets are relative to the arrangement start.

use std::collections::BTreeMap;

use anyhow::{anyhow, bail, Context, Result};

pub const PPQ: u32 = 384;

/// When a match plays each song of its file, from `MUSIC_TRACK` in the decomp.
const MATCH_SONGS: [&str; 19] = [
    "Game start",
    "Game end",
    "Inning change",
    "Home run",
    "Cutscene",
    "Minigame won",
    "Minigame start",
    "Minigame lost",
    "Star chance cutscene",
    "Scout mission, versus screen",
    "Scout mission won",
    "Scout mission failed",
    "Challenge minigame won",
    "Challenge minigame lost",
    "New record, first place",
    "New record",
    "Star chance, versus screen",
    "Batter celebration",
    "Scout mission, at bat",
];

/// A file of songs: the sound file whose instruments play them, and when the game plays each.
pub struct Use {
    pub path: &'static str,
    pub sounds: &'static str,
    pub names: &'static [&'static str],
}

const USES: [Use; 2] = [
    Use {
        path: "audio/sequenced_songs.dat",
        sounds: "audio/group_28.dat",
        names: &MATCH_SONGS,
    },
    Use {
        path: "audio/sequenced_songs_practice.dat",
        sounds: "audio/group_28_practice.dat",
        names: &["Home run"],
    },
];

/// How the game uses the song file at `path`, if it is one of the game's own.
pub fn use_of(path: &str) -> Option<&'static Use> {
    USES.iter().find(|u| u.path == path)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventKind {
    Note,
    Program,
    Control,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    /// absolute ticks
    pub time: i64,
    pub kind: EventKind,
    pub channel: u8,
    /// key / program / controller
    pub a: u8,
    /// velocity / value
    pub b: u8,
    /// note length in ticks
    pub length: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Song {
    pub offset: usize,
    pub bpm: u32,
    /// (time, bpm)
    pub tempo: Vec<(u32, u32)>,
    /// per track, 0xFF = none
    pub channels: Vec<u8>,
    pub events: Vec<Event>,
    pub track_count: usize,
}

impl Song {
    pub fn notes(&self) -> usize {
        self.events
            .iter()
            .filter(|e| e.kind == EventKind::Note)
            .count()
    }

    pub fn ticks(&self) -> i64 {
        self.events
            .iter()
            .map(|e| e.time + i64::from(e.length))
            .max()
            .unwrap_or(0)
    }

    /// Duration honouring tempo changes.
    pub fn seconds(&self) -> f64 {
        let mut tempo = self.tempo.clone();
        tempo.sort();
        if tempo.is_empty() {
            tempo = vec![(0, self.bpm)];
        }
        let end = self.ticks();
        let mut total = 0.0f64;
        let mut t: i64 = 0;
        let first = tempo[0].1;
        let mut bpm = if first != 0 {
            first
        } else if self.bpm != 0 {
            self.bpm
        } else {
            120
        };
        let mut segments: Vec<(i64, u32)> = tempo[1..]
            .iter()
            .map(|&(tt, b)| (i64::from(tt), b))
            .collect();
        segments.push((end, bpm));
        for (tt, b) in segments {
            let tt = tt.min(end);
            total += (tt - t) as f64 / f64::from(PPQ) * 60.0 / f64::from(bpm.max(1));
            t = tt;
            bpm = b;
        }
        total
    }
}

/// `N` big-endian u32s at `pos`, or None when they run past the data.
fn be_u32s<const N: usize>(data: &[u8], pos: usize) -> Option<[u32; N]> {
    let bytes = data.get(pos..)?.get(..4 * N)?;
    let mut out = [0u32; N];
    for (o, c) in out.iter_mut().zip(bytes.as_chunks::<4>().0.iter()) {
        *o = u32::from_be_bytes([c[0], c[1], c[2], c[3]]);
    }
    Some(out)
}

/// `n` big-endian u32s at `pos` as a Vec, or None when they run past the data.
fn be_u32_vec(data: &[u8], pos: usize, n: usize) -> Option<Vec<u32>> {
    let bytes = data.get(pos..)?.get(..4 * n)?;
    Some(
        bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| u32::from_be_bytes([c[0], c[1], c[2], c[3]]))
            .collect(),
    )
}

/// `n` bytes at `pos`, or None when they run past the data.
fn bytes_at(data: &[u8], pos: usize, n: usize) -> Option<&[u8]> {
    data.get(pos..)?.get(..n)
}

/// `base + rel`, saturating so a bad offset lands past the end of the data.
fn at(base: usize, rel: u32) -> usize {
    base.saturating_add(rel as usize)
}

pub fn is_arrangement(data: &[u8], base: usize) -> bool {
    if base.saturating_add(0x18 + 256) > data.len() {
        return false;
    }
    let Some([t, p, tm, _mt, info, _ts]) = be_u32s::<6>(data, base) else {
        return false;
    };
    if t != 0x18 || p % 4 != 0 || at(base, p) >= data.len() || at(base, tm) >= data.len() {
        return false;
    }
    let mut bpm = info & 0x0FFF_FFFF;
    if info & 0x4000_0000 != 0 {
        bpm >>= 10;
    }
    if !(20..=400).contains(&bpm) {
        return false;
    }
    let Some(tabs) = be_u32s::<64>(data, at(base, t)) else {
        return false;
    };
    let used: Vec<u32> = tabs.into_iter().filter(|&x| x != 0).collect();
    !used.is_empty() && used.iter().all(|&x| x % 4 == 0 && at(base, x) < data.len())
}

/// Section offsets of a song container, [] if the file is not one.
pub fn song_offsets(data: &[u8]) -> Result<Vec<usize>> {
    if data.len() < 0x20 {
        return Ok(Vec::new());
    }
    let Some([hdr]) = be_u32s::<1>(data, 0) else {
        return Ok(Vec::new());
    };
    if !(8..=0x400).contains(&hdr) || hdr % 4 != 0 {
        return Ok(Vec::new());
    }
    // the header table is read whole: a header larger than the data is an error
    let raw = be_u32_vec(data, 0, hdr as usize / 4)
        .ok_or_else(|| anyhow!("song container header runs past the data"))?;
    let offs: Vec<u32> = raw.into_iter().filter(|&o| o != 0).collect();
    match offs.first() {
        Some(&first) if first == hdr => {}
        _ => return Ok(Vec::new()),
    }
    if offs.iter().any(|&o| !is_arrangement(data, o as usize)) {
        return Ok(Vec::new());
    }
    Ok(offs.into_iter().map(|o| o as usize).collect())
}

pub fn parse_song(data: &[u8], base: usize) -> Result<Song> {
    let [t, p, tm, mt, info, _ts] = be_u32s::<6>(data, base)
        .ok_or_else(|| anyhow!("song header at {base:#x} runs past the data"))?;
    let mut bpm = info & 0x0FFF_FFFF;
    if info & 0x4000_0000 != 0 {
        bpm >>= 10;
    }
    let mut tempo = Vec::new();
    if mt != 0 {
        let mut pos = at(base, mt);
        while pos.saturating_add(8) <= data.len() {
            let Some([tt, b]) = be_u32s::<2>(data, pos) else {
                break;
            };
            if tt == 0xFFFF_FFFF {
                break;
            }
            tempo.push((tt, b));
            pos += 8;
        }
    }
    if tempo.is_empty() {
        tempo.push((0, bpm));
    }
    // a channel map shorter than 64 bytes stays short, as the slice in Python does
    let start = at(base, tm);
    let end = start.saturating_add(64).min(data.len());
    let channels: Vec<u8> = data.get(start..end).unwrap_or(&[]).to_vec();
    let mut song = Song {
        offset: base,
        bpm,
        tempo,
        channels,
        events: Vec::new(),
        track_count: 0,
    };
    let tabs = be_u32s::<64>(data, at(base, t))
        .ok_or_else(|| anyhow!("song track table runs past the data"))?;
    let ptab_base = at(base, p);
    for (tr, &toff) in tabs.iter().enumerate() {
        if toff == 0 {
            continue;
        }
        song.track_count += 1;
        let chan = song.channels.get(tr).copied().unwrap_or(0xFF);
        let chan = if chan == 0xFF { 0 } else { chan & 0x0F };
        let mut pos = at(base, toff);
        for _ in 0..4096 {
            if pos.saturating_add(12) > data.len() {
                break;
            }
            let Some(rec) = bytes_at(data, pos, 12) else {
                break;
            };
            let time = u32::from_be_bytes([rec[0], rec[1], rec[2], rec[3]]);
            let (prg, vel) = (rec[4], rec[5]);
            let pat = u16::from_be_bytes([rec[8], rec[9]]);
            let transpose = rec[10] as i8;
            let veladd = rec[11] as i8;
            pos += 12;
            if pat == 0xFFFF || pat == 0xFFFE {
                break;
            }
            if prg != 0xFF {
                song.events.push(Event {
                    time: i64::from(time),
                    kind: EventKind::Program,
                    channel: chan,
                    a: prg,
                    b: 0,
                    length: 0,
                });
            }
            if vel != 0xFF {
                song.events.push(Event {
                    time: i64::from(time),
                    kind: EventKind::Control,
                    channel: chan,
                    a: 7,
                    b: vel,
                    length: 0,
                });
            }
            let slot = ptab_base.saturating_add(pat as usize * 4);
            let poff = if slot.saturating_add(4) <= data.len() {
                be_u32s::<1>(data, slot).map_or(0, |[v]| v)
            } else {
                0
            };
            if poff == 0 || at(base, poff).saturating_add(8) > data.len() {
                continue;
            }
            decode_pattern(
                data,
                at(base, poff) + 8,
                i64::from(time),
                chan,
                transpose,
                veladd,
                &mut song.events,
            );
        }
    }
    // Python sorts by (time, kind != program, kind != control): program changes
    // first, then controllers, then notes, all stable within those groups.
    song.events.sort_by_key(|e| {
        let rank = match e.kind {
            EventKind::Program => 0,
            EventKind::Control => 1,
            EventKind::Note => 2,
        };
        (e.time, rank)
    });
    Ok(song)
}

fn decode_pattern(
    data: &[u8],
    start: usize,
    base_time: i64,
    chan: u8,
    transpose: i8,
    veladd: i8,
    out: &mut Vec<Event>,
) {
    let mut t = base_time;
    let mut pos = start;
    for _ in 0..(1 << 16) {
        let Some(h) = bytes_at(data, pos, 4) else {
            return;
        };
        let dt = u16::from_be_bytes([h[0], h[1]]);
        let (key, vel) = (h[2], h[3]);
        if key == 0xFF && vel == 0xFF {
            return;
        }
        t += i64::from(dt);
        if key & 0x80 != 0 {
            pos += 4;
            if vel == 0 {
                out.push(Event {
                    time: t,
                    kind: EventKind::Program,
                    channel: chan,
                    a: key & 0x7F,
                    b: 0,
                    length: 0,
                });
            } else if vel & 0x80 != 0 {
                // the MusyX controller form; (vel & 0x7F) < 0x80 always holds
                let ctl = vel & 0x7F;
                // channel-mode messages (0x78+) and MusyX specials are skipped
                if ctl < 120 {
                    out.push(Event {
                        time: t,
                        kind: EventKind::Control,
                        channel: chan,
                        a: ctl,
                        b: key & 0x7F,
                        length: 0,
                    });
                }
            }
            continue;
        }
        if key == 0 && vel == 0 {
            pos += 4;
            continue;
        }
        let Some(rest) = bytes_at(data, pos, 6) else {
            return;
        };
        let length = u16::from_be_bytes([rest[4], rest[5]]);
        pos += 6;
        let k = (i32::from(key) + i32::from(transpose)).clamp(0, 127) as u8;
        let v = (i32::from(vel) + i32::from(veladd)).clamp(1, 127) as u8;
        out.push(Event {
            time: t,
            kind: EventKind::Note,
            channel: chan,
            a: k,
            b: v,
            length,
        });
    }
}

pub fn parse_songs(data: &[u8]) -> Result<Vec<Song>> {
    song_offsets(data)?
        .into_iter()
        .map(|o| parse_song(data, o))
        .collect()
}

// ----------------------------------------------------------------- MIDI --
fn vlq(n: u64) -> Vec<u8> {
    let mut out = vec![(n & 0x7F) as u8];
    let mut n = n >> 7;
    while n != 0 {
        out.insert(0, 0x80 | (n & 0x7F) as u8);
        n >>= 7;
    }
    out
}

/// One MIDI message: (time, order, bytes). Within one time, order 1 (note off)
/// sorts before 2 (note on).
type Msg = (i64, u8, Vec<u8>);

/// Standard MIDI file (format 1): a tempo track plus one track per channel.
pub fn to_midi(song: &Song, name: &str) -> Result<Vec<u8>> {
    let mut tempo_msgs: Vec<Msg> = Vec::new();
    for &(tt, b) in &song.tempo {
        let usec = (60_000_000f64 / f64::from(b.max(1))) as u64;
        if usec >= 1 << 24 {
            bail!("tempo {b} bpm does not fit a MIDI tempo (needs 3 bytes)");
        }
        let mut m = vec![0xFF, 0x51, 0x03];
        m.extend_from_slice(&(usec as u32).to_be_bytes()[1..]);
        tempo_msgs.push((i64::from(tt), 0, m));
    }
    let tempo_track = track(&tempo_msgs, name)?;
    let mut by_chan: BTreeMap<u8, Vec<Msg>> = BTreeMap::new();
    for e in &song.events {
        let lst = by_chan.entry(e.channel).or_default();
        match e.kind {
            EventKind::Note => {
                lst.push((e.time, 2, vec![0x90 | e.channel, e.a, e.b]));
                lst.push((
                    e.time + i64::from(e.length.max(1)),
                    1,
                    vec![0x80 | e.channel, e.a, 0],
                ));
            }
            EventKind::Program => lst.push((e.time, 0, vec![0xC0 | e.channel, e.a & 0x7F])),
            EventKind::Control => {
                lst.push((e.time, 0, vec![0xB0 | e.channel, e.a & 0x7F, e.b & 0x7F]))
            }
        }
    }
    let mut tracks = vec![tempo_track];
    for (c, lst) in &by_chan {
        tracks.push(track(lst, &format!("channel {}", u16::from(*c) + 1))?);
    }
    let mut out = b"MThd".to_vec();
    out.extend_from_slice(&6u32.to_be_bytes());
    out.extend_from_slice(&1u16.to_be_bytes());
    out.extend_from_slice(&(tracks.len() as u16).to_be_bytes());
    out.extend_from_slice(&(PPQ as u16).to_be_bytes());
    for t in tracks {
        out.extend(t);
    }
    Ok(out)
}

fn track(msgs: &[Msg], name: &str) -> Result<Vec<u8>> {
    let mut body: Vec<u8> = Vec::new();
    if !name.is_empty() {
        // ASCII only: every other character is written as '?'
        let nm: Vec<u8> = name
            .chars()
            .map(|c| if c.is_ascii() { c as u8 } else { b'?' })
            .collect();
        body.extend_from_slice(&[0x00, 0xFF, 0x03]);
        body.extend(vlq(nm.len() as u64));
        body.extend(nm);
    }
    let mut sorted: Vec<&Msg> = msgs.iter().collect();
    sorted.sort_by_key(|m| (m.0, m.1));
    let mut last: i64 = 0;
    for (tt, _order, b) in sorted {
        let delta = (*tt - last).max(0) as u64;
        body.extend(vlq(delta));
        body.extend_from_slice(b);
        last = *tt;
    }
    body.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]);
    let len = u32::try_from(body.len()).context("MIDI track is too long")?;
    let mut out = b"MTrk".to_vec();
    out.extend_from_slice(&len.to_be_bytes());
    out.extend(body);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One track on channel 0 with one pattern: program 5, then C4 and E4 quarter notes.
    fn arrangement(bpm: u32) -> Vec<u8> {
        let hdr = 0x18u32;
        let ttab = hdr; // 64 x u32
        let tentry = ttab + 256; // one TENTRY + end marker
        let ptab = tentry + 24; // one pattern offset
        let tmtab = ptab + 4; // channel map (64 bytes)
        let mtrack = tmtab + 64; // tempo track
        let pattern = mtrack + 16;

        let ev = |dt: u16, key: u8, vel: u8| {
            let d = dt.to_be_bytes();
            vec![d[0], d[1], key, vel]
        };
        let note = |dt: u16, key: u8, vel: u8, len: u16| {
            let d = dt.to_be_bytes();
            let l = len.to_be_bytes();
            vec![d[0], d[1], key, vel, l[0], l[1]]
        };
        let mut events = Vec::new();
        events.extend(ev(0, 0x80 | 5, 0)); // program change 5
        events.extend(ev(0, 0x80 | 0x40, 0x80 | 7)); // controller 7 = 64
        events.extend(note(0, 60, 100, 384)); // C4, quarter
        events.extend(note(384, 64, 90, 192)); // E4 a quarter later, eighth long
        events.extend(ev(0, 0xFF, 0xFF));

        let mut out = Vec::new();
        for v in [ttab, ptab, tmtab, mtrack, bpm, 0] {
            out.extend(v.to_be_bytes());
        }
        out.extend(tentry.to_be_bytes());
        out.extend([0u8; 63 * 4]);
        // TENTRY: pattern 0, transpose +12, velocity -10
        out.extend(0u32.to_be_bytes());
        out.extend([0xFF, 0xFF, 0, 0]);
        out.extend(0u16.to_be_bytes());
        out.extend([12u8, (-10i8) as u8]);
        // end marker
        out.extend(0u32.to_be_bytes());
        out.extend([0xFF, 0xFF, 0, 0]);
        out.extend(0xFFFFu16.to_be_bytes());
        out.extend([0u8, 0]);
        out.extend(pattern.to_be_bytes());
        let mut chan_map = vec![0u8];
        chan_map.extend([0xFFu8; 63]);
        out.extend(chan_map);
        for v in [0u32, bpm, 0xFFFF_FFFF, 0xFFFF_FFFF] {
            out.extend(v.to_be_bytes());
        }
        out.extend([0u8; 8]); // pitch bend and modulation streams
        out.extend(events);
        out
    }

    fn container(arrs: &[Vec<u8>]) -> Vec<u8> {
        let hdr = if arrs.len() <= 2 { 8 } else { 16 };
        let mut offs = Vec::new();
        let mut body = Vec::new();
        for a in arrs {
            offs.push((hdr + body.len()) as u32);
            body.extend_from_slice(a);
            while body.len() % 32 != 0 {
                body.push(0);
            }
        }
        let mut out = Vec::new();
        for i in 0..hdr / 4 {
            out.extend(offs.get(i).copied().unwrap_or(0).to_be_bytes());
        }
        out.extend(body);
        out
    }

    #[test]
    fn song_parse_and_midi() {
        let data = container(&[arrangement(120), arrangement(90)]);
        let pad = arrangement(120).len().div_ceil(32) * 32;
        assert_eq!(song_offsets(&data).unwrap(), vec![8, 8 + pad]);
        let songs = parse_songs(&data).unwrap();
        assert_eq!(songs.len(), 2);
        assert_eq!(songs[1].bpm, 90);

        let s = &songs[0];
        let notes: Vec<(i64, u8, u8, u16)> = s
            .events
            .iter()
            .filter(|e| e.kind == EventKind::Note)
            .map(|e| (e.time, e.a, e.b, e.length))
            .collect();
        assert_eq!(notes, vec![(0, 72, 90, 384), (384, 76, 80, 192)]);
        assert_eq!(s.events[0].kind, EventKind::Program);
        assert_eq!(s.events[0].a, 5);
        assert_eq!(s.events[1].kind, EventKind::Control);
        assert_eq!(s.ticks(), 576);
        assert!((s.seconds() - 0.75).abs() < 1e-6);

        let mid = to_midi(s, "test").unwrap();
        assert_eq!(&mid[..4], b"MThd");
        assert_eq!(&mid[8..10], &1u16.to_be_bytes());
        assert_eq!(&mid[10..12], &2u16.to_be_bytes());
        assert_eq!(&mid[12..14], &(PPQ as u16).to_be_bytes());
        assert_eq!(mid.windows(4).filter(|w| *w == b"MTrk").count(), 2);
        assert!(mid.windows(3).any(|w| w == [0xFF, 0x51, 0x03]));
    }

    #[test]
    fn tempo_too_slow_for_midi_is_an_error() {
        let mut s = parse_songs(&container(&[arrangement(120)]))
            .unwrap()
            .remove(0);
        s.tempo = vec![(0, 3)];
        assert!(to_midi(&s, "slow").is_err());
    }

    #[test]
    fn not_a_container() {
        assert!(song_offsets(&[0u8; 16]).unwrap().is_empty());
        // a header larger than the data is an error, as in Python
        let mut big = vec![0u8; 0x20];
        big[..4].copy_from_slice(&0x400u32.to_be_bytes());
        assert!(song_offsets(&big).is_err());
    }
}
