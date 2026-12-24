//! The game's sequenced songs: the kit for a music program, and importing one back.

use std::sync::{Arc, Mutex};

use anyhow::{anyhow, ensure, Result};
use serde::Serialize;

use super::{lock, Store};
use crate::index::Entry;
use crate::instruments::{self, Instrument};
use crate::render::{self, Bank};
use crate::song::{self, Event, EventKind, Repeat, Song, PPQ};
use crate::songimport::{self, File, Made, Part, Settings};
use crate::{songkit, songmake};

/// The largest file of songs. The game has all of them in main memory during a match, so they
/// share it with the stadium and the characters (`park_size`). The original is 39 KB.
const LARGEST: usize = 128 * 1024;

/// An instrument that the page offers.
#[derive(Serialize)]
pub struct Choice {
    #[serde(flatten)]
    pub instrument: Instrument,
    pub sound: &'static str,
    /// The drums of a kit.
    pub drum_names: Vec<String>,
}

/// What the page shows of the files that the user picked.
#[derive(Serialize)]
pub struct Plan {
    pub parts: Vec<Part>,
    pub settings: Settings,
    pub instruments: Vec<Choice>,
    /// The first tempo in the files, and of the song that is replaced.
    pub tempo: Option<f64>,
    pub original_tempo: f64,
    /// The loops of the files and the original, in quarter notes.
    pub repeat: Option<(f64, f64)>,
    pub original_repeat: Option<(f64, f64)>,
    /// Quarter notes in a bar.
    pub bar: f64,
    pub notes: Vec<String>,
    /// With the settings, once through.
    pub seconds: f64,
    pub original_seconds: f64,
}

/// The one song that the game waits for: no other music starts until it has ended.
const WAITED_FOR: &str = "Star chance cutscene";

fn quarters(r: (i64, i64)) -> (f64, f64) {
    let q = |t: i64| t as f64 / f64::from(PPQ);
    (q(r.0), q(r.1))
}

impl Store {
    fn song(&self, e: &Entry, n: usize) -> Result<Song> {
        let songs = song::parse_songs(&self.data(e)?)?;
        let song = songs.into_iter().nth(n);
        song.ok_or_else(|| anyhow!("entry {} has no song {n}", e.id))
    }

    /// The song that an import replaces: the game's own, also when it was replaced before.
    fn original_song(&self, e: &Entry, n: usize) -> Result<Song> {
        let Some(data) = self.original(e)? else {
            return self.song(e, n);
        };
        let song = song::parse_songs(&data)?.into_iter().nth(n);
        song.map_or_else(|| self.song(e, n), Ok)
    }

    /// A loop in that song would keep the rest of the match without music.
    fn may_repeat(&self, e: &Entry, n: usize, made: Made) -> Result<Made> {
        ensure!(
            made.song.repeat.is_none() || self.song_names(e).get(n) != Some(&WAITED_FOR),
            "this song can't have a loop, since the game plays no other music until it has ended"
        );
        Ok(made)
    }

    fn song_title(&self, e: &Entry, n: usize) -> String {
        let name = self.song_names(e).get(n);
        name.map_or_else(|| format!("Song {}", n + 1), |s| s.to_string())
    }

    /// A zip file with all that a music program needs to work on a song, and its name.
    pub fn song_kit(&self, e: &Entry, n: usize) -> Result<(String, Vec<u8>)> {
        let wav = self.song_wav(e, n)?;
        let bank = self.song_bank(e)?;
        let title = self.song_title(e, n);
        let kit = songkit::build(&self.song(e, n)?, &title, &lock(&bank), &wav)?;
        Ok((title, kit))
    }

    /// A few notes of one of the instruments that play an entry's songs, as WAV.
    pub fn instrument_wav(&self, e: &Entry, i: Instrument) -> Result<Vec<u8>> {
        let bank = self.song_bank(e)?;
        let mut bank = lock(&bank);
        ensure!(
            bank.instruments().contains(&i),
            "the game has no instrument {} for its songs",
            i.number
        );
        let channel = if i.drums { 9 } else { 0 };
        let event = |time, kind, a, b, length| Event {
            time,
            kind,
            track: 0,
            channel,
            a,
            b,
            length,
        };
        let mut events = vec![event(0, EventKind::Program, i.number, 0, 0)];
        let step = if i.drums { 192 } else { 384 };
        for (k, key) in instruments::sample_keys(&bank, i).into_iter().enumerate() {
            events.push(event(
                k as i64 * step,
                EventKind::Note,
                key,
                110,
                step as u16,
            ));
        }
        let song = Song {
            offset: 0,
            bpm: 120,
            tempo: vec![(0, 120 * song::TEMPO_UNIT)],
            channels: Vec::new(),
            events,
            track_count: 1,
            repeat: None,
        };
        let start = self.song_start(e, 0, bank.setup());
        render::render(&song, &mut bank, start)
    }

    /// What MIDI files hold, and what they become with the settings, or the suggested ones.
    pub fn song_plan(
        &self,
        e: &Entry,
        n: usize,
        files: &[File],
        settings: Option<Settings>,
    ) -> Result<Plan> {
        let original = self.original_song(e, n)?;
        let bank: Arc<Mutex<Bank>> = self.song_bank(e)?;
        let bank = lock(&bank);
        let parts = songimport::parts(files);
        ensure!(!parts.is_empty(), "there are no notes in this file");
        let settings =
            settings.unwrap_or_else(|| songimport::defaults(files, &parts, &original, &bank));
        // settings that don't make a song yet still show, with what is wrong
        let (notes, seconds) =
            match songimport::build(files, &parts, &settings, &original, &bank, None)
                .and_then(|m| self.may_repeat(e, n, m))
            {
                Ok(m) => (m.notes, m.song.seconds()),
                Err(e) => (vec![format!("{e:#}")], 0.0),
            };
        let choices = bank.instruments().into_iter().map(|instrument| Choice {
            instrument,
            sound: instruments::sound(instrument),
            drum_names: match instrument.drums {
                true => instruments::drum_keys(&bank, instrument.number)
                    .into_iter()
                    .map(instruments::drum)
                    .collect(),
                false => Vec::new(),
            },
        });
        let bpm = |t: &(u32, u32)| f64::from(t.1) / f64::from(song::TEMPO_UNIT);
        let loops = |r: &Repeat| quarters((r.start, r.end));
        Ok(Plan {
            parts,
            settings,
            instruments: choices.collect(),
            tempo: files.iter().find_map(|f| f.midi.tempo.first()).map(bpm),
            original_tempo: original.tempo.first().map_or(120.0, bpm),
            repeat: files.iter().find_map(|f| f.midi.repeat).map(quarters),
            original_repeat: original.repeat.as_ref().map(loops),
            bar: files.iter().find_map(|f| f.midi.bar).unwrap_or(4.0),
            notes,
            seconds,
            original_seconds: original.seconds(),
        })
    }

    fn made_song(
        &self,
        e: &Entry,
        n: usize,
        files: &[File],
        settings: &Settings,
        only: Option<usize>,
    ) -> Result<Made> {
        let original = self.original_song(e, n)?;
        let bank = self.song_bank(e)?;
        let bank = lock(&bank);
        let parts = songimport::parts(files);
        songimport::build(files, &parts, settings, &original, &bank, only)
            .and_then(|m| self.may_repeat(e, n, m))
    }

    /// The imported song as the game would play it, or only one of its parts.
    pub fn song_preview(
        &self,
        e: &Entry,
        n: usize,
        files: &[File],
        settings: &Settings,
        only: Option<usize>,
    ) -> Result<Vec<u8>> {
        let made = self.made_song(e, n, files, settings, only)?;
        // what the game would read, not what was meant to be written
        let song = song::parse_song(&songmake::alone(&made.song)?, 32)?;
        let bank = self.song_bank(e)?;
        let mut bank = lock(&bank);
        let start = self.song_start(e, n, bank.setup());
        render::render(&song, &mut bank, start)
    }

    /// A file of songs with only the imported one. Song `n` of `e` gives the instruments, and
    /// what the settings take from the original.
    pub fn new_song(
        &self,
        e: &Entry,
        n: usize,
        files: &[File],
        settings: &Settings,
    ) -> Result<(Vec<u8>, Vec<String>)> {
        let original = self.original_song(e, n)?;
        let bank = self.song_bank(e)?;
        let parts = songimport::parts(files);
        let made = songimport::build(files, &parts, settings, &original, &lock(&bank), None)?;
        let notes = |s: &Song| {
            let all = s.events.iter().filter(|e| e.kind == song::EventKind::Note);
            let mut all: Vec<_> = all.map(|e| (e.time, e.channel, e.a, e.length)).collect();
            all.sort_unstable();
            all
        };
        ensure!(
            notes(&made.song) != notes(&original),
            "these are the notes of the game's own song, which a mod shouldn't hold. C code can \
             play that song from the game's file"
        );
        let data = songmake::alone(&made.song)?;
        ensure!(
            data.len() <= LARGEST,
            "this song is too long: it would take {} KB, and the game has room for {} KB",
            data.len().div_ceil(1024),
            LARGEST / 1024
        );
        Ok((data, made.notes))
    }

    /// The entry's file with the imported song in place of song `n`.
    pub fn with_imported_song(
        &self,
        e: &Entry,
        n: usize,
        files: &[File],
        settings: &Settings,
    ) -> Result<(Vec<u8>, Vec<String>)> {
        let made = self.made_song(e, n, files, settings, None)?;
        let data = songmake::with_song(&self.data(e)?, n, &made.song)?;
        ensure!(
            data.len() <= LARGEST,
            "this song is too long: the songs would take {} KB together, and the game has room for \
             {} KB",
            data.len().div_ceil(1024),
            LARGEST / 1024
        );
        Ok((data, made.notes))
    }
}
