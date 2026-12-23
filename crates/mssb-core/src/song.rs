//! Port of zzzzdat/song.py.
//!
//! MusyX sequenced songs (the menu, jingle and results music) and MIDI export.
//!
//! The game's sequenced music lives in two files referenced from game.rel: a
//! container whose sections are 19 song arrangements, and a one-song container.
//! `sndSeqPlayEx` plays them on the instrument bank (MusyX group 31). The
//! arrangement layout is the one `seqStartPlay` in the decomp's seq.c parses:
//!
//! ```text
//!     ARR     0x00 u32 tTab      track table: 64 x u32 offset of a TENTRY list (0 = unused)
//!             0x04 u32 pTab      pattern table: u32 offsets, one per pattern
//!             0x08 u32 tmTab     MIDI channel per track (u8 x 64, 0xFF = none)
//!             0x0C u32 mTrack    tempo track: {u32 time, u32 bpm} until time 0xFFFFFFFF (0 = constant)
//!             0x10 u32 info      bits 0..27 bpm (<<10 when bit 30 set), bit 31 = track sections used
//!             0x14 u32 loopPoint the time that a song with looping tracks goes back to
//!     TENTRY  (0xC) u32 time, u8 prgChange (0xFF none), u8 velocity (0xFF none), u8 res[2],
//!             u16 pattern (0xFFFF ends the track, 0xFFFE loops: the last u16 is then the entry
//!             to go on with), s8 transpose, s8 velocityAdd
//!     pattern u32 8, u32 pitchBendStream, u32 modulationStream (0 = none), then events:
//!             u16 dt, u8 key, u8 velocity            (4 bytes) when key & 0x80:
//!                 velocity 0    -> program change key & 0x7F
//!                 velocity 1    -> controller 0x82 (MusyX)
//!                 velocity&0x80 -> controller (velocity & 0x7F) = key & 0x7F
//!             u16 dt, u8 0, u8 0                     (4 bytes) rest
//!             u16 dt, u8 key, u8 velocity, u16 len   (6 bytes) note
//!             key 0xFF, velocity 0xFF ends the pattern
//!     stream  pairs of (delta time, change of the value) until the bytes 80 00. Each is one byte
//!             with 7 bits, or two with 15 when the first has 0x80; changes are signed.
//!     Times are ticks (384 per quarter note). Each event's time is a delta from the previous
//!     event in the pattern or stream.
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
    /// Pitch bend: 14 bits in `a` (high) and `b` (low), 0x2000 is the middle.
    Bend,
    /// The modulation wheel, in 14 bits like the pitch bend.
    Modulation,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    /// absolute ticks
    pub time: i64,
    pub kind: EventKind,
    pub track: u8,
    pub channel: u8,
    /// key / program / controller
    pub a: u8,
    /// velocity / value
    pub b: u8,
    /// note length in ticks
    pub length: u16,
}

/// The part that a song plays again and again: from `end` it goes back to `start`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Repeat {
    pub start: i64,
    pub end: i64,
    /// A bit for each track that plays again. The others end for good.
    pub tracks: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Song {
    pub offset: usize,
    pub bpm: u32,
    /// (time, bpm)
    pub tempo: Vec<(u32, u32)>,
    /// per track, 0xFF = none
    pub channels: Vec<u8>,
    /// By time, and for the same time by track, in the order that the track has them.
    pub events: Vec<Event>,
    pub track_count: usize,
    pub repeat: Option<Repeat>,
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
    let [t, p, tm, mt, info, back] = be_u32s::<6>(data, base)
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
        repeat: None,
    };
    let (mut looping, mut last) = (0u64, 0i64);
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
                last = last.max(i64::from(time));
                if pat == 0xFFFE {
                    looping |= 1 << tr;
                }
                break;
            }
            let track = tr as u8;
            if prg != 0xFF {
                song.events.push(Event {
                    time: i64::from(time),
                    kind: EventKind::Program,
                    track,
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
                    track,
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
            if poff == 0 || at(base, poff).saturating_add(12) > data.len() {
                continue;
            }
            let mut events = Vec::new();
            let [_, bend, modulation] = be_u32s::<3>(data, at(base, poff)).unwrap_or_default();
            for (off, from, kind) in [
                (modulation, 0, EventKind::Modulation),
                (bend, 0x2000, EventKind::Bend),
            ] {
                if off != 0 {
                    decode_stream(data, at(base, off), from, kind, &mut events);
                }
            }
            let start = at(base, poff) + 12;
            let end = decode_pattern(data, start, transpose, veladd, &mut events);
            // the wheels stop with the pattern
            events.retain(|e| e.time <= end);
            // the sequencer moves the wheels before it starts a note of the same time
            events.sort_by_key(|e| e.time);
            song.events.extend(events.into_iter().map(|e| Event {
                time: e.time + i64::from(time),
                track,
                channel: chan,
                ..e
            }));
        }
    }
    // stable, so each track keeps its order
    song.events.sort_by_key(|e| e.time);
    if looping != 0 {
        song.repeat = Some(Repeat {
            start: i64::from(back),
            end: last,
            tracks: looping,
        });
    }
    Ok(song)
}

/// `GetStreamValue`: a delta time and a change, or None at the end of the stream.
fn stream_value(data: &[u8], pos: &mut usize) -> Option<(i64, i64)> {
    let first = bytes_at(data, *pos, 2)?;
    if first == [0x80, 0] {
        return None;
    }
    let mut next = |bits: u32| {
        let b = *data.get(*pos)?;
        *pos += 1;
        let (mut v, mut bits) = (i64::from(b & 0x7F), bits);
        if b & 0x80 != 0 {
            v = v << 8 | i64::from(*data.get(*pos)?);
            *pos += 1;
            bits += 8;
        }
        Some((v, bits))
    };
    let (dt, _) = next(7)?;
    let (v, bits) = next(7)?;
    let signed = if v >> (bits - 1) & 1 == 1 {
        v - (1 << bits)
    } else {
        v
    };
    Some((dt, signed))
}

/// A pattern's pitch bend or modulation. Times are from the pattern's start.
fn decode_stream(data: &[u8], start: usize, from: i64, kind: EventKind, out: &mut Vec<Event>) {
    let (mut pos, mut time, mut value) = (start, 0, from);
    while let Some((dt, change)) = stream_value(data, &mut pos) {
        time += dt;
        value = (value + change).clamp(0, 0x3FFF);
        out.push(Event {
            time,
            kind,
            track: 0,
            channel: 0,
            a: (value >> 7) as u8,
            b: (value & 0x7F) as u8,
            length: 0,
        });
    }
}

/// A pattern's events, and when it ends. Times are from its start, and the caller fills in the
/// track.
fn decode_pattern(
    data: &[u8],
    start: usize,
    transpose: i8,
    veladd: i8,
    out: &mut Vec<Event>,
) -> i64 {
    let mut t = 0;
    let mut pos = start;
    for _ in 0..(1 << 16) {
        let Some(h) = bytes_at(data, pos, 4) else {
            return t;
        };
        let dt = u16::from_be_bytes([h[0], h[1]]);
        let (key, vel) = (h[2], h[3]);
        t += i64::from(dt);
        if key == 0xFF && vel == 0xFF {
            return t;
        }
        if key & 0x80 != 0 {
            pos += 4;
            if vel == 0 {
                out.push(Event {
                    time: t,
                    kind: EventKind::Program,
                    track: 0,
                    channel: 0,
                    a: key & 0x7F,
                    b: 0,
                    length: 0,
                });
            } else if vel & 0x80 != 0 {
                // the MusyX controller form; (vel & 0x7F) < 0x80 always holds
                let ctl = vel & 0x7F;
                // reset and "all notes off" are the only channel messages that MusyX knows
                if ctl < 120 || ctl == 121 || ctl == 123 {
                    out.push(Event {
                        time: t,
                        kind: EventKind::Control,
                        track: 0,
                        channel: 0,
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
            return t;
        };
        let length = u16::from_be_bytes([rest[4], rest[5]]);
        pos += 6;
        let k = (i32::from(key) + i32::from(transpose)).clamp(0, 127) as u8;
        let v = (i32::from(vel) + i32::from(veladd)).clamp(1, 127) as u8;
        out.push(Event {
            time: t,
            kind: EventKind::Note,
            track: 0,
            channel: 0,
            a: k,
            b: v,
            length,
        });
    }
    t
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
            EventKind::Bend => lst.push((e.time, 0, vec![0xE0 | e.channel, e.b, e.a])),
            EventKind::Modulation => {
                lst.push((e.time, 0, vec![0xB0 | e.channel, 1, e.a, 0, 33, e.b]))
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
        out.extend([0, 0, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0]); // no pitch bend or modulation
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
    fn streams_hold_changes() {
        // 5 ticks: +1, 0x100 ticks: -2, 3 ticks: +0x1000, end
        let bytes = [5, 1, 0x81, 0x00, 0x7E, 3, 0x90, 0x00, 0x80, 0x00];
        let mut out = Vec::new();
        decode_stream(&bytes, 0, 0x2000, EventKind::Bend, &mut out);
        let got: Vec<(i64, i64)> = out
            .iter()
            .map(|e| (e.time, i64::from(e.a) << 7 | i64::from(e.b)))
            .collect();
        assert_eq!(got, [(5, 0x2001), (0x105, 0x1FFF), (0x108, 0x2FFF)]);
    }

    #[test]
    fn a_looping_track_goes_back() {
        let mut data = arrangement(120);
        data[0x14..0x18].copy_from_slice(&96u32.to_be_bytes());
        let end = 0x18 + 256 + 12;
        data[end..end + 4].copy_from_slice(&768u32.to_be_bytes());
        data[end + 8..end + 10].copy_from_slice(&0xFFFEu16.to_be_bytes());
        let song = parse_song(&data, 0).unwrap();
        let repeat = Repeat {
            start: 96,
            end: 768,
            tracks: 1,
        };
        assert_eq!(song.repeat, Some(repeat));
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
