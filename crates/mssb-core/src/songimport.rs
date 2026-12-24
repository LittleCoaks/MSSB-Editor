//! Makes a song of the game from MIDI files.
//!
//! Music programs keep different things when they save MIDI: many leave out the instruments, the
//! tempo or the loop, and some save each part as a file of its own. So `parts` lists what the
//! files hold, `defaults` suggests settings, taken from the song that is replaced where the files
//! say nothing, and `build` makes the song with the settings that the user picked.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{bail, ensure, Result};
use serde::{Deserialize, Serialize};

use crate::instruments::{
    by_name, drum, drum_keys, like_general_midi, of_channel, part_number, Instrument,
};
use crate::midi::{self, Message, Midi, What};
use crate::render::Bank;
use crate::song::{Event, EventKind, Repeat, Song, PPQ, TEMPO_UNIT};

/// Voices that the game has for music.
const VOICES: usize = 48;
const DRUMS: u8 = 9;

pub struct File {
    pub name: String,
    pub midi: Midi,
}

/// The notes of one channel of one track.
#[derive(Debug, Clone, Serialize)]
pub struct Part {
    pub name: String,
    pub notes: usize,
    pub low: u8,
    pub high: u8,
    /// In quarter notes.
    pub first: f64,
    pub last: f64,
    /// The instrument numbers that the file itself has.
    pub programs: Vec<u8>,
    pub volume: bool,
    pub pan: bool,
    pub reverb: bool,
    #[serde(skip)]
    channel: u8,
    #[serde(skip)]
    number: Option<u8>,
    /// The number is from the name that an exported part has.
    #[serde(skip)]
    named: bool,
    #[serde(skip)]
    messages: Vec<Message>,
}

/// What becomes of a part.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Setting {
    pub skip: bool,
    /// None: the ones in the file.
    pub instrument: Option<Instrument>,
    /// None: as in the file, or full, middle and none.
    pub volume: Option<u8>,
    pub pan: Option<u8>,
    pub reverb: Option<u8>,
    /// How much later the part starts, in quarter notes.
    #[serde(default)]
    pub later: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tempo {
    File,
    Original,
    Bpm(f64),
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Loop {
    None,
    File,
    Original,
    /// Start and end in quarter notes.
    At(f64, f64),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    pub parts: Vec<Setting>,
    pub tempo: Tempo,
    pub repeat: Loop,
}

fn quarters(ticks: i64) -> f64 {
    ticks as f64 / f64::from(PPQ)
}

fn ticks(quarters: f64) -> i64 {
    (quarters * f64::from(PPQ)).round() as i64
}

/// Every part of the files that has notes.
pub fn parts(files: &[File]) -> Vec<Part> {
    let mut out = Vec::new();
    for f in files {
        let stem = f.name.rsplit_once('.').map_or(&*f.name, |s| s.0);
        let mut found: Vec<(&str, u8, Vec<Message>)> = Vec::new();
        for t in &f.midi.tracks {
            let channels: BTreeSet<u8> = t.messages.iter().map(|m| m.channel).collect();
            for c in channels {
                let of = |m: &&Message| m.channel == c;
                found.push((&t.name, c, t.messages.iter().filter(of).cloned().collect()));
            }
        }
        found.retain(|p| p.2.iter().any(|m| matches!(m.what, What::Note { .. })));
        let many = found.len() > 1;
        let several = found.iter().map(|p| p.1).collect::<BTreeSet<_>>().len() > 1;
        for (track, channel, messages) in found {
            let named = part_number(track).or_else(|| part_number(stem).filter(|_| !many));
            let name = match (track, many) {
                ("", false) => stem.to_string(),
                ("", true) => format!("channel {}", channel + 1),
                _ => track.to_string(),
            };
            let mut p = Part {
                name,
                notes: 0,
                low: 127,
                high: 0,
                first: f64::MAX,
                last: 0.0,
                programs: Vec::new(),
                volume: false,
                pan: false,
                reverb: false,
                channel,
                named: named.is_some(),
                number: named.or(several.then_some(channel + 1)),
                messages: Vec::new(),
            };
            for m in &messages {
                match m.what {
                    What::Note { key, length, .. } => {
                        p.notes += 1;
                        (p.low, p.high) = (p.low.min(key), p.high.max(key));
                        p.first = p.first.min(quarters(m.time));
                        p.last = p.last.max(quarters(m.time + length));
                    }
                    What::Program(n) if !p.programs.contains(&n) => p.programs.push(n),
                    What::Control { number: 7, .. } => p.volume = true,
                    What::Control { number: 10, .. } => p.pan = true,
                    What::Control { number: 91, .. } => p.reverb = true,
                    _ => {}
                }
            }
            p.messages = messages;
            out.push(p);
        }
    }
    out
}

/// The first value that a channel of a song gives a controller.
fn control(song: &Song, channel: u8, number: u8) -> Option<u8> {
    let is = |e: &&Event| (e.channel, e.kind, e.a) == (channel, EventKind::Control, number);
    song.events.iter().find(is).map(|e| e.b)
}

/// Suggested settings for the parts, in place of `original`.
pub fn defaults(files: &[File], parts: &[Part], original: &Song, bank: &Bank) -> Settings {
    let has = |i: Instrument| bank.page(i.number, i.drums).is_some();
    let has_all = |p: &Part, drums| {
        let mut all = p.programs.iter();
        !p.programs.is_empty() && all.all(|&number| has(Instrument { number, drums }))
    };
    // the drum kit that has the most of the notes, and of two alike the original's
    let has_drums = |p: &Part| p.channel == DRUMS || by_name(&p.name).is_some_and(|i| i.drums);
    let hits: Vec<u8> = parts
        .iter()
        .filter(|p| has_drums(p))
        .flat_map(|p| p.messages.iter())
        .filter_map(|m| match m.what {
            What::Note { key, .. } => Some(key),
            _ => None,
        })
        .collect();
    let own = of_channel(original, DRUMS);
    let kits = bank.instruments().into_iter().filter(|i| i.drums);
    let kit = kits.max_by_key(|&i| {
        let keys = drum_keys(bank, i.number);
        (
            hits.iter().filter(|k| keys.contains(k)).count(),
            Some(i) == own,
        )
    });
    let mut out = Vec::new();
    for (i, p) in parts.iter().enumerate() {
        // the part of the original that it was, or the one in the same place
        let number = p.number.unwrap_or(i as u8 + 1);
        let channel = number.saturating_sub(1);
        let was = of_channel(original, channel);
        let hint = by_name(&p.name).filter(|_| !p.named);
        let drums = has_drums(p) && !p.named
            || p.channel == DRUMS
            || was.is_some_and(|w| w.drums) && p.number.is_some();
        let same = was.filter(|w| p.programs.first() == Some(&w.number));
        // the numbers are the game's own in a file that the editor made
        let ours = (same.is_some() || p.named) && has_all(p, drums);
        let instrument = if ours {
            None
        } else if drums {
            was.filter(|w| w.drums && p.named).or(kit)
        } else if hint.is_some() {
            hint
        } else if let Some(&program) = p.programs.first() {
            let number = like_general_midi(program);
            Some(Instrument { number, drums })
        } else {
            was.filter(|w| !w.drums)
        };
        // some instruments have only a few keys, which another part's notes wouldn't fit
        let plays = |i: Instrument| {
            p.messages.iter().all(|m| match m.what {
                What::Note { key, .. } => bank
                    .commands(i.number, key, i.drums)
                    .is_ok_and(|c| !c.is_empty()),
                _ => true,
            })
        };
        let all = bank.instruments().into_iter().filter(|i| i.drums == drums);
        let fallback = all.clone().find(|&i| plays(i)).or(all.clone().next());
        let from = |have: bool, c: u8, usual: u8| match have {
            true => None,
            false if p.named => control(original, channel, c),
            false => Some(usual),
        };
        out.push(Setting {
            instrument: match instrument {
                Some(i) if !has(i) || !drums && !p.named && !plays(i) => fallback,
                None if !ours => fallback,
                i => i,
            },
            volume: from(p.volume, 7, 100),
            pan: from(p.pan, 10, 64),
            reverb: from(p.reverb, 91, 0),
            ..Setting::default()
        });
    }
    let length = parts.iter().map(|p| p.last).fold(0.0, f64::max);
    let fits = |r: &Repeat| quarters(r.start) < length && quarters(r.end) < length + 4.0;
    Settings {
        parts: out,
        tempo: match files.iter().any(|f| !f.midi.tempo.is_empty()) {
            true => Tempo::File,
            false => Tempo::Original,
        },
        repeat: match original.repeat {
            _ if files.iter().any(|f| f.midi.repeat.is_some()) => Loop::File,
            Some(r) if fits(&r) => Loop::Original,
            _ => Loop::None,
        },
    }
}

/// A song, and what the user should know about it.
#[derive(Debug)]
pub struct Made {
    pub song: Song,
    pub notes: Vec<String>,
}

fn key_name(key: u8) -> String {
    const NAMES: [&str; 12] = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    let k = usize::from(key);
    format!("{}{}", NAMES[k % 12], (k / 12) as i64 - 1)
}

/// Makes the song. `only` leaves out every part but one, to listen to it.
pub fn build(
    files: &[File],
    parts: &[Part],
    settings: &Settings,
    original: &Song,
    bank: &Bank,
    only: Option<usize>,
) -> Result<Made> {
    ensure!(
        settings.parts.len() == parts.len(),
        "the settings are for other files"
    );
    let used: Vec<(&Part, &Setting)> = parts
        .iter()
        .zip(&settings.parts)
        .filter(|(_, s)| !s.skip)
        .collect();
    ensure!(!used.is_empty(), "there are no notes to import");
    ensure!(used.len() <= 60, "a song has room for 60 tracks; join some");
    let channels = channels_of(&used)?;
    let mut notes = Vec::new();
    let mut events: Vec<Event> = Vec::new();
    let mut dropped = BTreeSet::new();
    let mut silent = BTreeMap::new();
    let shown = only.and_then(|i| parts.get(i));
    for (track, ((p, s), &channel)) in used.iter().zip(&channels).enumerate() {
        if shown.is_some_and(|o| !std::ptr::eq(o, *p)) {
            continue;
        }
        let mut c = Converter {
            channel,
            track: track as u8,
            events: Vec::new(),
            dropped: &mut dropped,
        };
        c.run(p, s);
        let mine = c.events;
        let mut program = None;
        let mut missing: BTreeSet<u8> = BTreeSet::new();
        for e in &mine {
            match e.kind {
                EventKind::Program => program = Some(e.a),
                EventKind::Note => {
                    let Some(n) = program else {
                        bail!("choose an instrument for \"{}\"", p.name);
                    };
                    if bank.commands(n, e.a, channel == DRUMS)?.is_empty() {
                        missing.insert(e.a);
                    }
                }
                _ => {}
            }
        }
        if !missing.is_empty() {
            silent.insert(&p.name, (program.filter(|_| channel == DRUMS), missing));
        }
        events.extend(mine);
    }
    for (name, (kit, keys)) in silent {
        notes.push(match kit {
            Some(kit) => {
                let list =
                    |keys: Vec<u8>| keys.into_iter().map(drum).collect::<Vec<_>>().join(", ");
                format!(
                    "\"{name}\" has drums that kit {kit} doesn't have, so they are silent: {}. \
                     The kit has {}.",
                    list(keys.into_iter().collect()),
                    list(drum_keys(bank, kit))
                )
            }
            None => {
                let keys: Vec<String> = keys.into_iter().map(key_name).collect();
                format!(
                    "\"{name}\" has notes that its instrument can't play, so they are silent: {} \
                     (C4 is middle C).",
                    keys.join(", ")
                )
            }
        });
    }
    if !dropped.is_empty() {
        let list: Vec<&str> = dropped.into_iter().collect();
        notes.push(format!(
            "The game can't do these, so they are left out: {}.",
            list.join(", ")
        ));
    }

    let tempo = tempo_of(files, settings, original)?;
    let repeat = match settings.repeat {
        Loop::None => None,
        Loop::File => files.iter().find_map(|f| f.midi.repeat),
        Loop::Original => original.repeat.map(|r| (r.start, r.end)),
        Loop::At(a, b) => Some((ticks(a), ticks(b))),
    };
    events.sort_by_key(|e| e.time);
    if let Some((start, end)) = repeat {
        ensure!(
            start >= 0 && start < end,
            "the loop has to end after it starts"
        );
        let before = events.len();
        events.retain(|e| e.time < end || e.kind != EventKind::Note);
        if events.len() < before {
            notes.push(format!(
                "{} notes come after the end of the loop, so they never play.",
                before - events.len()
            ));
        }
        events.retain(|e| e.time < end);
        chase(&mut events, start);
    }
    let sounding = events.iter().any(|e| e.kind == EventKind::Note);
    ensure!(sounding, "there are no notes to import");
    let most = voices(&events);
    if most > VOICES {
        notes.push(format!(
            "Up to {most} notes sound at once. The game has {VOICES} voices for music, so some \
             will be cut off."
        ));
    }
    let tracks = used.len();
    let song = Song {
        offset: 0,
        bpm: tempo[0].1 / TEMPO_UNIT,
        tempo,
        channels,
        events,
        track_count: tracks,
        repeat: repeat.map(|(start, end)| Repeat {
            start,
            end,
            tracks: (1 << tracks) - 1,
        }),
    };
    Ok(Made { song, notes })
}

/// The channel of each part: its own if it is free, and 10 for drums.
fn channels_of(used: &[(&Part, &Setting)]) -> Result<Vec<u8>> {
    let mut taken = BTreeSet::from([DRUMS]);
    let mut out = Vec::new();
    let mut kit = None;
    for (p, s) in used {
        let drums = s.instrument.map_or(p.channel == DRUMS, |i| i.drums);
        if drums {
            ensure!(
                kit.is_none_or(|k| k == s.instrument.map(|i| i.number)),
                "every part with drums needs the same drum kit"
            );
            kit = Some(s.instrument.map(|i| i.number));
            out.push(DRUMS);
            continue;
        }
        let own = p.number.map(|n| n - 1).filter(|c| !taken.contains(c));
        let free = || (0..16).find(|c| !taken.contains(c));
        let Some(c) = own.or_else(free) else {
            bail!("a song has room for 15 parts beside the drums; leave some out or join them");
        };
        taken.insert(c);
        out.push(c);
    }
    Ok(out)
}

fn tempo_of(files: &[File], settings: &Settings, original: &Song) -> Result<Vec<(u32, u32)>> {
    let mut tempo = match settings.tempo {
        Tempo::Original => original.tempo.clone(),
        Tempo::File => {
            let found = files.iter().find(|f| !f.midi.tempo.is_empty());
            found.map_or_else(|| original.tempo.clone(), |f| f.midi.tempo.clone())
        }
        Tempo::Bpm(b) => vec![(0, (b * f64::from(TEMPO_UNIT)).round() as u32)],
    };
    // MIDI starts with 120 where a file gives no tempo
    if tempo.first().is_none_or(|t| t.0 > 0) {
        tempo.insert(0, (0, 120 * TEMPO_UNIT));
    }
    let odd = |t: &&(u32, u32)| !(20 * TEMPO_UNIT..=400 * TEMPO_UNIT).contains(&t.1);
    if let Some(t) = tempo.iter().find(odd) {
        let bpm = f64::from(t.1) / f64::from(TEMPO_UNIT);
        bail!("the tempo has to be 20 to 400 bpm, not {bpm:.0}");
    }
    Ok(tempo)
}

/// Turns a part's messages into events of the song.
struct Converter<'a> {
    channel: u8,
    track: u8,
    events: Vec<Event>,
    dropped: &'a mut BTreeSet<&'static str>,
}

impl Converter<'_> {
    fn push(&mut self, time: i64, kind: EventKind, a: u8, b: u8, length: u16) {
        self.events.push(Event {
            time,
            kind,
            track: self.track,
            channel: self.channel,
            a,
            b,
            length,
        });
    }

    fn run(&mut self, p: &Part, s: &Setting) {
        if let Some(i) = s.instrument {
            self.push(0, EventKind::Program, i.number, 0, 0);
        }
        for (number, value) in [(91, s.reverb), (10, s.pan), (7, s.volume)] {
            if let Some(v) = value {
                self.push(0, EventKind::Control, number, v.min(127), 0);
            }
        }
        let later = ticks(s.later);
        let pedal = pedal(&p.messages);
        let mut wheel = 0;
        for m in &p.messages {
            let time = (m.time + later).max(0);
            match m.what {
                What::Note {
                    key,
                    velocity,
                    length,
                } => {
                    let end = m.time + length;
                    let held = pedal.iter().find(|h| h.0 <= end && end < h.1);
                    let length = held.map_or(end, |h| h.1) - m.time;
                    let length = u16::try_from(length).unwrap_or(u16::MAX);
                    self.push(time, EventKind::Note, key, velocity, length);
                }
                What::Program(n) if s.instrument.is_none() => {
                    self.push(time, EventKind::Program, n, 0, 0);
                }
                What::Program(_) => {}
                What::Bend(v) => {
                    self.push(time, EventKind::Bend, (v >> 7) as u8, (v & 0x7F) as u8, 0);
                }
                What::Control { number, value } => {
                    let set = match number {
                        7 => s.volume.is_some(),
                        10 => s.pan.is_some(),
                        91 => s.reverb.is_some(),
                        _ => false,
                    };
                    if !set {
                        self.control(time, number, value, &mut wheel);
                    }
                }
            }
        }
        // stable: what the settings give comes before the file's own of the same time
        self.events.sort_by_key(|e| e.time);
    }

    fn control(&mut self, time: i64, number: u8, value: u8, wheel: &mut u8) {
        match number {
            1 => {
                *wheel = value;
                self.push(time, EventKind::Modulation, value, 0, 0);
            }
            33 => match self.events.last_mut() {
                Some(e) if (e.kind, e.time) == (EventKind::Modulation, time) => e.b = value,
                _ => self.push(time, EventKind::Modulation, *wheel, value, 0),
            },
            65 if value >= 64 => {
                self.dropped.insert("glides between notes");
            }
            93 if value > 0 => {
                self.dropped.insert("chorus");
            }
            5..=7 | 10 | 11 | 38 | 65 | 84 | 91 | 93 | 98..=101 | 121 | 123 => {
                self.push(time, EventKind::Control, number, value, 0);
            }
            // the pedal is part of the notes' lengths, and the game has no use for the rest
            _ => {}
        }
    }
}

/// When the sustain pedal is down.
fn pedal(messages: &[Message]) -> Vec<(i64, i64)> {
    let mut out: Vec<(i64, i64)> = Vec::new();
    let mut down = None;
    let mut end = 0;
    for m in messages {
        end = end.max(m.time);
        if let What::Note { length, .. } = m.what {
            end = end.max(m.time + length);
        }
        if let What::Control { number: 64, value } = m.what {
            match (down, value >= 64) {
                (None, true) => down = Some(m.time),
                (Some(from), false) => {
                    out.push((from, m.time));
                    down = None;
                }
                _ => {}
            }
        }
    }
    out.extend(down.map(|from| (from, end)));
    out
}

/// Makes the loop start with the instruments and controllers that it had the first time, where
/// the end of the loop leaves others.
fn chase(events: &mut Vec<Event>, start: i64) {
    let mut first: BTreeMap<(u8, u8, u8), Event> = BTreeMap::new();
    let mut last = BTreeMap::new();
    for e in events.iter() {
        let key = match e.kind {
            EventKind::Note => continue,
            EventKind::Program => (e.track, 0, 0),
            EventKind::Bend => (e.track, 1, 0),
            EventKind::Modulation => (e.track, 2, 0),
            // what a parameter's number and value do can't be told from the last ones
            EventKind::Control if matches!(e.a, 6 | 38 | 98..=101 | 121 | 123) => continue,
            EventKind::Control => (e.track, 3, e.a),
        };
        if e.time < start {
            first.insert(key, e.clone());
        }
        last.insert(key, (e.a, e.b));
    }
    let at = events.partition_point(|e| e.time < start);
    // a wheel that wasn't touched before the loop is in the middle, or down
    for (&(track, kind, _), _) in last.iter().filter(|(k, _)| matches!(k.1, 1 | 2)) {
        let Some(like) = events.iter().find(|e| e.track == track) else {
            continue;
        };
        first.entry((track, kind, 0)).or_insert(Event {
            kind: if kind == 1 {
                EventKind::Bend
            } else {
                EventKind::Modulation
            },
            a: if kind == 1 { 64 } else { 0 },
            b: 0,
            length: 0,
            ..like.clone()
        });
    }
    let new = first.into_iter().filter(|(k, e)| last[k] != (e.a, e.b));
    let new: Vec<Event> = new.map(|(_, e)| Event { time: start, ..e }).collect();
    events.splice(at..at, new);
}

/// The most notes that sound at once.
fn voices(events: &[Event]) -> usize {
    let mut ends: Vec<i64> = Vec::new();
    let mut most = 0;
    for e in events.iter().filter(|e| e.kind == EventKind::Note) {
        ends.retain(|&t| t > e.time);
        ends.push(e.time + i64::from(e.length));
        most = most.max(ends.len());
    }
    most
}

/// Reads the uploaded files.
pub fn read(files: &[(String, Vec<u8>)]) -> Result<Vec<File>> {
    ensure!(!files.is_empty(), "choose a MIDI file");
    let mut out = Vec::new();
    for (name, data) in files {
        let midi = midi::read(data).map_err(|e| e.context(name.clone()))?;
        out.push(File {
            name: name.clone(),
            midi,
        });
    }
    // parts exported one by one come in the order of their names
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(time: i64, length: i64) -> Message {
        let what = What::Note {
            key: 60,
            velocity: 100,
            length,
        };
        Message {
            time,
            channel: 0,
            what,
        }
    }

    fn control(time: i64, number: u8, value: u8) -> Message {
        Message {
            time,
            channel: 0,
            what: What::Control { number, value },
        }
    }

    fn part(channel: u8, number: Option<u8>, messages: Vec<Message>) -> Part {
        Part {
            name: "x".into(),
            notes: 1,
            low: 60,
            high: 60,
            first: 0.0,
            last: 1.0,
            programs: Vec::new(),
            volume: false,
            pan: false,
            reverb: false,
            channel,
            number,
            named: false,
            messages,
        }
    }

    fn with(number: u8, drums: bool) -> Setting {
        Setting {
            instrument: Some(Instrument { number, drums }),
            ..Setting::default()
        }
    }

    fn converted(messages: Vec<Message>, s: &Setting) -> (Vec<Event>, BTreeSet<&'static str>) {
        let mut dropped = BTreeSet::new();
        let mut c = Converter {
            channel: 2,
            track: 0,
            events: Vec::new(),
            dropped: &mut dropped,
        };
        c.run(&part(0, None, messages), s);
        (c.events, dropped)
    }

    #[test]
    fn the_pedal_holds_notes() {
        let m = vec![
            control(0, 64, 127),
            note(0, 100),
            note(500, 100),
            control(400, 64, 0),
        ];
        let mut m = m;
        m.sort_by_key(|m| m.time);
        let (events, _) = converted(m, &with(4, false));
        let lengths: Vec<u16> = events
            .iter()
            .filter(|e| e.kind == EventKind::Note)
            .map(|e| e.length)
            .collect();
        assert_eq!(lengths, [400, 100]);
        // the player has no pedal of its own
        assert!(!events.iter().any(|e| e.a == 64));
    }

    #[test]
    fn a_setting_replaces_what_the_file_has() {
        let m = vec![
            control(0, 7, 30),
            control(0, 10, 20),
            control(0, 93, 40),
            control(0, 104, 1),
            note(0, 10),
        ];
        let s = Setting {
            volume: Some(90),
            later: 2.0,
            ..with(4, false)
        };
        let (events, dropped) = converted(m, &s);
        let of = |n: u8| -> Vec<(i64, u8)> {
            let is = |e: &&Event| e.kind == EventKind::Control && e.a == n;
            events.iter().filter(is).map(|e| (e.time, e.b)).collect()
        };
        assert_eq!(of(7), [(0, 90)]);
        assert_eq!(of(10), [(768, 20)]);
        assert!(of(104).is_empty() && of(93).is_empty());
        assert_eq!(dropped.into_iter().collect::<Vec<_>>(), ["chorus"]);
        assert_eq!((events[0].kind, events[0].a), (EventKind::Program, 4));
    }

    #[test]
    fn channels_are_kept_or_given() {
        let parts = [
            part(0, None, Vec::new()),
            part(0, Some(1), Vec::new()),
            part(0, Some(1), Vec::new()),
            part(0, None, Vec::new()),
        ];
        let settings = [
            with(4, false),
            with(4, false),
            with(4, false),
            with(3, true),
        ];
        let used: Vec<_> = parts.iter().zip(&settings).collect();
        assert_eq!(channels_of(&used).unwrap(), [0, 1, 2, 9]);
        let other = with(1, true);
        let kits = [(&parts[0], &settings[3]), (&parts[1], &other)];
        assert!(channels_of(&kits).is_err());
        let many: Vec<_> = (0..16).map(|_| (&parts[0], &settings[0])).collect();
        assert!(channels_of(&many[..15]).is_ok());
        assert!(channels_of(&many).is_err());
    }

    #[test]
    fn a_loop_starts_as_it_did_the_first_time() {
        let e = |time, kind, a, b| Event {
            time,
            kind,
            track: 0,
            channel: 0,
            a,
            b,
            length: 0,
        };
        let mut events = vec![
            e(0, EventKind::Program, 4, 0),
            e(0, EventKind::Control, 7, 100),
            e(0, EventKind::Control, 10, 64),
            e(384, EventKind::Note, 60, 100),
            e(500, EventKind::Control, 7, 20),
            e(600, EventKind::Bend, 80, 0),
        ];
        chase(&mut events, 384);
        let new: Vec<_> = events[3..5]
            .iter()
            .map(|e| (e.time, e.kind, e.a, e.b))
            .collect();
        assert_eq!(
            new,
            [
                (384, EventKind::Bend, 64, 0),
                (384, EventKind::Control, 7, 100)
            ]
        );
        assert_eq!(events.len(), 8);
        assert_eq!(events[5].kind, EventKind::Note);
    }
}
