//! Standard MIDI files: writing a song as one, and reading the ones that music programs make.
//!
//! A song's file has a tempo track and one track per channel. Text markers `loopStart` and
//! `loopEnd` hold its loop, as many players of game music expect. Bank selects are left out: the
//! game's sound library ignores them, and a SoundFont player would look for a bank that isn't
//! there.

use std::collections::BTreeMap;

use anyhow::{bail, ensure, Context, Result};

use crate::song::{EventKind, Song, PPQ, TEMPO_UNIT};

const LOOP_START: &str = "loopStart";
const LOOP_END: &str = "loopEnd";

fn vlq(n: u64) -> Vec<u8> {
    let mut out = vec![(n & 0x7F) as u8];
    let mut n = n >> 7;
    while n != 0 {
        out.insert(0, 0x80 | (n & 0x7F) as u8);
        n >>= 7;
    }
    out
}

/// ASCII only: every other character is written as '?'.
fn ascii(s: &str) -> Vec<u8> {
    s.chars()
        .map(|c| if c.is_ascii() { c as u8 } else { b'?' })
        .collect()
}

fn text(kind: u8, s: &str) -> Vec<u8> {
    let s = ascii(s);
    let mut m = vec![0xFF, kind];
    m.extend(vlq(s.len() as u64));
    m.extend(s);
    m
}

/// One MIDI message: (time, order, bytes). Within one time, order 1 (note off)
/// sorts before 2 (note on).
type Msg = (i64, u8, Vec<u8>);

/// Standard MIDI file (format 1): a tempo track plus one track per channel, which `part` names.
pub fn write(song: &Song, name: &str, part: impl Fn(u8) -> String) -> Result<Vec<u8>> {
    let mut tempo_msgs: Vec<Msg> = Vec::new();
    for &(tt, t) in &song.tempo {
        let bpm = f64::from(t.max(1)) / f64::from(TEMPO_UNIT);
        let usec = (60_000_000f64 / bpm).round() as u64;
        if usec >= 1 << 24 {
            bail!("tempo {bpm} bpm does not fit a MIDI tempo (needs 3 bytes)");
        }
        let mut m = vec![0xFF, 0x51, 0x03];
        m.extend_from_slice(&(usec as u32).to_be_bytes()[1..]);
        tempo_msgs.push((i64::from(tt), 0, m));
    }
    if let Some(r) = song.repeat {
        tempo_msgs.push((r.start, 1, text(6, LOOP_START)));
        tempo_msgs.push((r.end, 1, text(6, LOOP_END)));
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
            EventKind::Control if matches!(e.a, 0 | 32) => {}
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
        tracks.push(track(lst, &part(*c))?);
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
        body.push(0);
        body.extend(text(3, name));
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

// -------------------------------------------------------------- reading --

/// A channel message or note, with its time in the song format's ticks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub time: i64,
    pub channel: u8,
    pub what: What,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum What {
    Note {
        key: u8,
        velocity: u8,
        length: i64,
    },
    Program(u8),
    Control {
        number: u8,
        value: u8,
    },
    /// 14 bits
    Bend(u16),
}

#[derive(Debug, Clone, Default)]
pub struct Track {
    pub name: String,
    /// By time, in the order that the file has them.
    pub messages: Vec<Message>,
}

/// What a MIDI file holds, with every time in ticks of 384 to a quarter note.
#[derive(Debug, Clone, Default)]
pub struct Midi {
    pub tracks: Vec<Track>,
    /// (time, tempo in `TEMPO_UNIT`s)
    pub tempo: Vec<(u32, u32)>,
    /// Quarter notes in a bar, if the file says so.
    pub bar: Option<f64>,
    /// The loop that its markers give.
    pub repeat: Option<(i64, i64)>,
}

struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let rest = self.data.get(self.at..).unwrap_or(&[]);
        let bytes = rest.get(..n).context("the MIDI file ends too early")?;
        self.at += n;
        Ok(bytes)
    }

    fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn number(&mut self) -> Result<usize> {
        let mut v = 0;
        for _ in 0..4 {
            let b = self.byte()?;
            v = v << 7 | usize::from(b & 0x7F);
            if b & 0x80 == 0 {
                return Ok(v);
            }
        }
        bail!("the MIDI file has a number that is too long")
    }
}

/// Reads a MIDI file of format 0 or 1.
pub fn read(data: &[u8]) -> Result<Midi> {
    // a RIFF file can hold the MIDI file in a chunk
    let data = match data {
        [b'R', b'I', b'F', b'F', ..] => {
            let at = data.windows(4).position(|w| w == b"MThd");
            &data[at.context("this is not a MIDI file")?..]
        }
        _ => data,
    };
    let mut r = Reader { data, at: 0 };
    ensure!(
        data.starts_with(b"MThd") && data.len() >= 14,
        "this is not a MIDI file"
    );
    let head = &data[4..14];
    let word = |i: usize| u16::from_be_bytes([head[i], head[i + 1]]);
    let len = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
    let (format, division) = (word(4), word(8));
    ensure!(
        format < 2,
        "this MIDI file holds separate songs (format 2); save it as format 0 or 1"
    );
    ensure!(
        division & 0x8000 == 0 && division != 0,
        "this MIDI file counts in video frames; save it with ticks per quarter note"
    );
    r.at = 8 + len;
    let scale = |t: i64| {
        let d = i64::from(division);
        (t * i64::from(PPQ) + d / 2) / d
    };
    let mut out = Midi::default();
    let (mut start, mut end) = (None, None);
    while r.at + 8 <= data.len() {
        let tag = r.take(4)?;
        let n = r.take(4)?;
        let n = u32::from_be_bytes([n[0], n[1], n[2], n[3]]) as usize;
        let body = r.take(n)?;
        if tag != b"MTrk" {
            continue;
        }
        let mut t = Reader { data: body, at: 0 };
        let mut track = Track::default();
        // the notes that sound: where they are in the messages, and when they started
        let mut on: Vec<(u8, u8, usize, i64)> = Vec::new();
        let (mut now, mut status) = (0i64, 0u8);
        while t.at < body.len() {
            now += t.number()? as i64;
            let time = scale(now);
            let first = t.byte()?;
            if first == 0xFF {
                let kind = t.byte()?;
                let n = t.number()?;
                let v = t.take(n)?;
                match (kind, v) {
                    (0x2F, _) => break,
                    (3, _) if track.name.is_empty() => {
                        track.name = String::from_utf8_lossy(v).trim().to_string();
                    }
                    (0x51, &[a, b, c]) => {
                        let usec = u32::from_be_bytes([0, a, b, c]).max(1);
                        let t = 6e7 * f64::from(TEMPO_UNIT) / f64::from(usec);
                        out.tempo.push((time as u32, t.round() as u32));
                    }
                    (0x58, &[num, den, ..]) if num > 0 && den < 8 => {
                        let bar = f64::from(num) * 4.0 / f64::from(1u32 << den);
                        out.bar.get_or_insert(bar);
                    }
                    (1 | 6 | 7, _) => match String::from_utf8_lossy(v).trim() {
                        s if s.eq_ignore_ascii_case(LOOP_START) => start = Some(time),
                        s if s.eq_ignore_ascii_case(LOOP_END) => end = Some(time),
                        _ => {}
                    },
                    _ => {}
                }
                continue;
            }
            if matches!(first, 0xF0 | 0xF7) {
                let n = t.number()?;
                t.take(n)?;
                continue;
            }
            ensure!(
                first < 0xF0,
                "the MIDI file has a message that it can't have"
            );
            let a = if first & 0x80 != 0 {
                status = first;
                t.byte()?
            } else {
                ensure!(status != 0, "the MIDI file starts with half a message");
                first
            } & 0x7F;
            let two = !matches!(status >> 4, 0xC | 0xD);
            let b = if two { t.byte()? & 0x7F } else { 0 };
            let channel = status & 0x0F;
            let what = match status >> 4 {
                0x9 if b > 0 => {
                    on.push((channel, a, track.messages.len(), now));
                    What::Note {
                        key: a,
                        velocity: b,
                        length: 0,
                    }
                }
                0x8 | 0x9 => {
                    // the first note of the key that still sounds ends
                    let found = on.iter().position(|o| (o.0, o.1) == (channel, a));
                    if let Some(i) = found {
                        let (_, _, at, from) = on.remove(i);
                        end_note(&mut track.messages[at].what, scale(now) - scale(from));
                    }
                    continue;
                }
                0xB => What::Control {
                    number: a,
                    value: b,
                },
                0xC => What::Program(a),
                0xE => What::Bend(u16::from(b) << 7 | u16::from(a)),
                _ => continue,
            };
            track.messages.push(Message {
                time,
                channel,
                what,
            });
        }
        // notes that never end stop with the track
        for (_, _, at, from) in on {
            end_note(&mut track.messages[at].what, scale(now) - scale(from));
        }
        out.tracks.push(track);
    }
    out.tempo.sort_by_key(|t| t.0);
    if let (Some(a), Some(b)) = (start, end) {
        out.repeat = (a < b).then_some((a, b));
    }
    Ok(out)
}

fn end_note(what: &mut What, ticks: i64) {
    if let What::Note { length, .. } = what {
        *length = ticks.max(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(division: u16, tracks: &[&[u8]]) -> Vec<u8> {
        let mut out = b"MThd\0\0\0\x06\0\x01".to_vec();
        out.extend((tracks.len() as u16).to_be_bytes());
        out.extend(division.to_be_bytes());
        for t in tracks {
            out.extend(b"MTrk");
            out.extend((t.len() as u32).to_be_bytes());
            out.extend(*t);
        }
        out
    }

    #[test]
    fn reads_running_status_and_scales_times() {
        // 96 ticks to a quarter; the second note uses running status and ends with velocity 0
        let t = [
            0, 0xFF, 3, 4, b'B', b'a', b's', b's', 0, 0x91, 60, 100, 48, 60, 0, 0, 62, 90, 96,
            0x81, 62, 0, 0, 0xFF, 0x2F, 0,
        ];
        let m = read(&file(96, &[&t])).unwrap();
        assert_eq!(m.tracks[0].name, "Bass");
        let note = |key, velocity, length| What::Note {
            key,
            velocity,
            length,
        };
        let got: Vec<_> = m.tracks[0]
            .messages
            .iter()
            .map(|m| (m.time, m.channel, m.what))
            .collect();
        assert_eq!(
            got,
            [(0, 1, note(60, 100, 192)), (192, 1, note(62, 90, 384))]
        );
        assert!(m.tempo.is_empty() && m.repeat.is_none());
    }

    #[test]
    fn a_repeated_key_ends_in_the_order_it_started() {
        let t = [
            0, 0x90, 60, 100, 10, 60, 90, 10, 60, 0, 20, 60, 0, 0, 0xFF, 0x2F, 0,
        ];
        let m = read(&file(384, &[&t])).unwrap();
        let lengths: Vec<i64> = m.tracks[0]
            .messages
            .iter()
            .map(|m| match m.what {
                What::Note { length, .. } => length,
                _ => 0,
            })
            .collect();
        assert_eq!(lengths, [20, 30]);
    }

    #[test]
    fn refuses_what_is_no_song() {
        assert!(read(b"RIFF....WAVE").is_err());
        assert!(read(&file(0xE728, &[])).is_err()); // 25 frames a second
        let cut = file(96, &[&[0, 0x90, 60]]);
        assert!(read(&cut).is_err());
    }
}
