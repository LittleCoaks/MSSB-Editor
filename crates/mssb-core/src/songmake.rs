//! Writes songs in the game's format, which `song` describes and reads.
//!
//! Each track gets one pattern, or two when the song loops: up to the place where the loop
//! starts, and from there on.

use anyhow::{ensure, Context, Result};

use crate::song::{song_offsets, Event, EventKind, Song, TEMPO_UNIT};

const TRACKS: usize = 64;
const HEADER: usize = 0x18;

/// One number of a pitch bend or modulation stream: 7 bits in a byte, or 15 in two.
fn number(v: i64, signed: bool, out: &mut Vec<u8>) {
    let short = if signed {
        (-64..64).contains(&v)
    } else {
        v < 128
    };
    if short {
        out.push((v & 0x7F) as u8);
    } else {
        out.extend_from_slice(&((v & 0x7FFF) as u16 | 0x8000).to_be_bytes());
    }
}

/// The changes of the pitch bend or modulation in a pattern that starts at `from`.
fn stream(events: &[&Event], kind: EventKind, from: i64, first: i64) -> Vec<u8> {
    let (mut time, mut value) = (from, first);
    let mut out = Vec::new();
    for e in events.iter().filter(|e| e.kind == kind) {
        let mut wait = e.time - time;
        while wait > 0x7FFF {
            number(0x7FFF, false, &mut out);
            number(0, true, &mut out);
            wait -= 0x7FFF;
        }
        let to = i64::from(e.a & 0x7F) << 7 | i64::from(e.b & 0x7F);
        number(wait, false, &mut out);
        number(to - value, true, &mut out);
        (time, value) = (e.time, to);
    }
    if !out.is_empty() {
        out.extend([0x80, 0]);
    }
    out
}

/// The notes, instruments and controllers of a pattern.
fn notes(events: &[&Event], from: i64) -> Vec<u8> {
    let mut time = from;
    let mut out = Vec::new();
    let mut event = |at: i64, key: u8, velocity: u8, length: Option<u16>| {
        let mut wait = at - time;
        while wait > 0xFFFF {
            out.extend([0xFF, 0xFF, 0, 0]);
            wait -= 0xFFFF;
        }
        out.extend((wait as u16).to_be_bytes());
        out.extend([key, velocity]);
        if let Some(l) = length {
            out.extend(l.to_be_bytes());
        }
        time = at;
    };
    for e in events {
        match e.kind {
            EventKind::Note => event(e.time, e.a & 0x7F, e.b.clamp(1, 127), Some(e.length)),
            EventKind::Program => event(e.time, 0x80 | e.a, 0, None),
            // 127 and its highest value would read as the end of the pattern, and the library
            // knows no controller from 120 on but these
            EventKind::Control if e.a < 120 || matches!(e.a, 121 | 123) => {
                event(e.time, 0x80 | e.b, 0x80 | e.a, None);
            }
            _ => {}
        }
    }
    // the pitch bend and the modulation stop with the pattern
    let end = events.last().map_or(from, |e| e.time);
    event(end, 0xFF, 0xFF, None);
    out
}

/// A song in the game's format.
pub fn encode(song: &Song) -> Result<Vec<u8>> {
    let mut tracks: Vec<Vec<&Event>> = vec![Vec::new(); TRACKS];
    for e in &song.events {
        let t = tracks.get_mut(usize::from(e.track));
        t.context("a song has at most 64 tracks")?.push(e);
    }
    let words = |v: &[u32]| -> Vec<u8> { v.iter().flat_map(|x| x.to_be_bytes()).collect() };
    // the track lists: when each pattern starts, and its number
    let mut lists: Vec<u8> = Vec::new();
    let mut starts = [0u32; TRACKS];
    let mut channels = [0xFFu8; TRACKS];
    let mut patterns: Vec<[Vec<u8>; 3]> = Vec::new();
    let first_list = HEADER + 4 * TRACKS;
    for (t, events) in tracks.iter().enumerate() {
        let Some(first) = events.first() else {
            continue;
        };
        channels[t] = first.channel;
        starts[t] = (first_list + lists.len()) as u32;
        let repeat = song.repeat.filter(|r| r.tracks >> t & 1 == 1);
        let cut = repeat.map_or(events.len(), |r| {
            events.partition_point(|e| e.time < r.start)
        });
        let again = repeat.map(|r| (r.start, &events[cut..]));
        for (from, part) in [(0, &events[..cut])].into_iter().chain(again) {
            lists.extend(words(&[from as u32]));
            lists.extend([0xFF, 0xFF, 0, 0]);
            let n = u16::try_from(patterns.len())?;
            lists.extend(n.to_be_bytes());
            lists.extend([0, 0]);
            patterns.push([
                notes(part, from),
                stream(part, EventKind::Bend, from, 0x2000),
                stream(part, EventKind::Modulation, from, 0),
            ]);
        }
        let last = events.last().map_or(0, |e| e.time);
        let (end, mark, back) = repeat.map_or((last, 0xFFFFu16, 0u16), |r| (r.end, 0xFFFE, 1));
        lists.extend(words(&[end as u32]));
        lists.extend([0xFF, 0xFF, 0, 0]);
        lists.extend(mark.to_be_bytes());
        lists.extend(back.to_be_bytes());
    }
    ensure!(!patterns.is_empty(), "the song has no notes");

    let whole = song.tempo.iter().all(|t| t.1 % TEMPO_UNIT == 0);
    let tempo = |t: u32| if whole { t / TEMPO_UNIT } else { t };
    let first = song.tempo.first().map_or(120 * TEMPO_UNIT, |t| t.1);
    let pattern_table = first_list + lists.len();
    let channel_table = pattern_table + 4 * patterns.len();
    let tempo_table = channel_table + TRACKS;
    let mut body = Vec::new();
    let at = tempo_table + 8 * (song.tempo.len() + 1);
    let mut offsets = Vec::new();
    for [notes, bend, modulation] in &patterns {
        let start = at + body.len();
        offsets.push(start as u32);
        let bend_at = start + 12 + notes.len();
        let place = |s: &[u8], at: usize| if s.is_empty() { 0 } else { at as u32 };
        body.extend(words(&[
            8,
            place(bend, bend_at),
            place(modulation, bend_at + bend.len()),
        ]));
        for part in [notes, bend, modulation] {
            body.extend(part);
        }
        body.resize(body.len().next_multiple_of(4), 0);
    }
    let mut out = words(&[
        HEADER as u32,
        pattern_table as u32,
        channel_table as u32,
        tempo_table as u32,
        tempo(first) | if whole { 0 } else { 0x4000_0000 },
        song.repeat.map_or(0, |r| r.start as u32),
    ]);
    out.extend(words(&starts));
    out.extend(lists);
    out.extend(words(&offsets));
    out.extend(channels);
    for &(time, t) in &song.tempo {
        out.extend(words(&[time, tempo(t)]));
    }
    out.extend(words(&[u32::MAX, u32::MAX]));
    out.extend(body);
    Ok(out)
}

/// A file of songs with only this one, 32 bytes in.
pub fn alone(song: &Song) -> Result<Vec<u8>> {
    let mut out = 32u32.to_be_bytes().to_vec();
    out.resize(32, 0);
    out.extend(encode(song)?);
    out.resize(out.len().next_multiple_of(32), 0);
    Ok(out)
}

/// A file of songs with song `n` replaced. The others stay as they are.
pub fn with_song(data: &[u8], n: usize, song: &Song) -> Result<Vec<u8>> {
    let offsets = song_offsets(data)?;
    ensure!(n < offsets.len(), "the file has no song {}", n + 1);
    let mut out = data[..offsets[0]].to_vec();
    let mut places = out
        .as_chunks::<4>()
        .0
        .iter()
        .map(|w| *w != [0; 4])
        .collect::<Vec<_>>();
    let new = encode(song)?;
    for (i, &from) in offsets.iter().enumerate() {
        let next = offsets.iter().filter(|&&o| o > from).min();
        let old = &data[from..next.copied().unwrap_or(data.len())];
        let slot = places.iter().position(|&p| p).context("song table")?;
        places[slot] = false;
        let at = out.len() as u32;
        out[slot * 4..slot * 4 + 4].copy_from_slice(&at.to_be_bytes());
        out.extend(if i == n { &new } else { old });
        out.resize(out.len().next_multiple_of(32), 0);
    }
    Ok(out)
}
