//! The sequenced songs of a real game. Needs MSSB_GAME, and is skipped without it.

use std::collections::BTreeSet;
use std::path::Path;

use mssb_core::game::Game;
use mssb_core::player::KNOWN;
use mssb_core::song::{parse_songs, Event, EventKind, Song};
use mssb_core::store::Store;
use mssb_core::{instruments, midi, songimport};

fn store() -> Option<Store> {
    let game = std::env::var("MSSB_GAME").ok()?;
    let game = Game::detect(Some(Path::new(&game)), None);
    Some(Store::open(None, None, Some(game)).unwrap())
}

/// The game plays the songs with instruments that the songs' own notes ask for.
#[test]
fn every_note_has_an_instrument() {
    let Some(st) = store() else {
        return;
    };
    let (mut files, mut silent) = (0, Vec::new());
    for e in st.entries.iter().filter(|e| !st.song_names(e).is_empty()) {
        files += 1;
        let songs = parse_songs(&st.data(e).unwrap()).unwrap();
        assert_eq!(songs.len(), st.song_names(e).len());
        let bank = st.song_bank(e).unwrap();
        let bank = bank.lock().unwrap();
        for (song, name) in songs.iter().zip(st.song_names(e)) {
            let mut program = [None; 16];
            for ev in &song.events {
                let c = usize::from(ev.channel);
                match ev.kind {
                    EventKind::Program => program[c] = Some(ev.a),
                    EventKind::Control | EventKind::Bend | EventKind::Modulation => {}
                    EventKind::Note => {
                        let p = program[c].expect("a note before its instrument");
                        let commands = bank.commands(p, ev.a, c == 9).unwrap();
                        if commands.is_empty() {
                            silent.push((*name, ev.channel, p, ev.a));
                        }
                        // the player carries out everything that the instruments ask for
                        let odd: Vec<_> = commands.iter().filter(|c| !KNOWN.contains(c)).collect();
                        assert!(odd.is_empty(), "{name}: {odd:x?}");
                    }
                }
            }
        }
    }
    assert_eq!(files, 2);
    // a drum that isn't in the kit, so the game doesn't play it either
    assert_eq!(silent, [("Scout mission won", 9, 3, 44)]);
}

type Bare = (i64, EventKind, u8, u8, u8, u16);

/// A song's events without their tracks and the bank selects, which a MIDI file doesn't get.
fn bare(song: &Song) -> Vec<Bare> {
    let kept = |e: &&Event| e.kind != EventKind::Control || !matches!(e.a, 0 | 32);
    let events = song.events.iter().filter(kept);
    events
        .map(|e| (e.time, e.kind, e.channel, e.a, e.b, e.length))
        .collect()
}

/// A song of a mod's own, with a game song's instruments.
#[test]
fn a_song_can_be_a_file_of_its_own() {
    let Some(st) = store() else {
        return;
    };
    let path = "audio/sequenced_songs.dat";
    let id = st.paths.iter().find(|p| p.1 == path).unwrap().0;
    let e = st.get(&id.to_string()).unwrap();
    let mut song = parse_songs(&st.data(e).unwrap()).unwrap()[2].clone();
    let made = |song: &Song| {
        let mid = midi::write(song, "", |_| String::new()).unwrap();
        let files = songimport::read(&[("song.mid".into(), mid)]).unwrap();
        let plan = st.song_plan(e, 2, &files, None).unwrap();
        st.new_song(e, 2, &files, &plan.settings)
    };
    let why = made(&song).unwrap_err().to_string();
    assert!(why.contains("the game's own song"), "{why}");
    for ev in &mut song.events {
        if ev.kind == EventKind::Note && ev.channel != 9 {
            ev.a += 1;
        }
    }
    let (data, _) = made(&song).unwrap();
    assert_eq!(mssb_core::formats::identify(&data).unwrap().kind, "songs");
    let back = parse_songs(&data).unwrap();
    assert_eq!(back.len(), 1);
    assert_eq!(bare(&back[0]).len(), bare(&song).len());
}

/// A file as a program writes it that saves one clip at a time: notes on channel 1, and no
/// instruments, controllers or tempo.
fn clip(song: &Song, channel: u8) -> Vec<u8> {
    let mut only = song.clone();
    only.events
        .retain(|e| e.channel == channel && e.kind == EventKind::Note);
    for e in &mut only.events {
        e.channel = 0;
    }
    (only.tempo, only.repeat) = (Vec::new(), None);
    midi::write(&only, "", |_| String::new()).unwrap()
}

#[test]
fn songs_come_back_from_midi() {
    let Some(st) = store() else {
        return;
    };
    for (path, count) in [
        ("audio/sequenced_songs.dat", 19),
        ("audio/sequenced_songs_practice.dat", 1),
    ] {
        let id = st.paths.iter().find(|p| p.1 == path).unwrap().0;
        let e = st.get(&id.to_string()).unwrap();
        let data = st.data(e).unwrap();
        let songs = parse_songs(&data).unwrap();
        assert_eq!(songs.len(), count);
        let bank = st.song_bank(e).unwrap();
        for (n, song) in songs.iter().enumerate() {
            // everything that the editor exports
            let mid = st.midi(e, n).unwrap();
            let files = songimport::read(&[("song.mid".into(), mid)]).unwrap();
            let plan = st.song_plan(e, n, &files, None).unwrap();
            // the drum that isn't in the kit
            let warned = (path, n) == ("audio/sequenced_songs.dat", 10);
            assert_eq!(
                plan.notes.is_empty(),
                !warned,
                "{path} {n}: {:?}",
                plan.notes
            );
            let (new, _) = st.with_imported_song(e, n, &files, &plan.settings).unwrap();
            let back = parse_songs(&new).unwrap();
            let mut want = bare(song);
            if (path, n) == ("audio/sequenced_songs.dat", 7) {
                // the end of its loop leaves one part elsewhere than the start had it
                let at = want.iter().position(|w| w.0 >= 4616).unwrap();
                want.insert(at, (4616, EventKind::Control, 2, 10, 74, 0));
            }
            let (mut got, sorted) = (bare(&back[n]), |v: &mut Vec<Bare>| {
                v.sort_by_key(|e| (e.0, e.2))
            });
            sorted(&mut got);
            sorted(&mut want);
            assert_eq!(got, want, "{path} {n}");
            assert_eq!(back[n].tempo, song.tempo, "{path} {n}");
            let loops = |s: &Song| s.repeat.map(|r| (r.start, r.end));
            assert_eq!(loops(&back[n]), loops(song), "{path} {n}");
            for (k, other) in songs.iter().enumerate().filter(|s| s.0 != n) {
                assert_eq!(back[k].events, other.events, "{path} {n} changed {k}");
            }

            // one clip at a time, in files with the parts' names
            let channels: BTreeSet<u8> = song.events.iter().map(|e| e.channel).collect();
            let clips: Vec<(String, Vec<u8>)> = channels
                .iter()
                .map(|&c| {
                    let name = instruments::part_name(song, c);
                    (format!("{name}.mid"), clip(song, c))
                })
                .collect();
            let files = songimport::read(&clips).unwrap();
            let plan = st.song_plan(e, n, &files, None).unwrap();
            let parts = songimport::parts(&files);
            let bank = bank.lock().unwrap();
            let made =
                songimport::build(&files, &parts, &plan.settings, song, &bank, None).unwrap();
            let notes = |s: &Song| -> Vec<Bare> {
                let mut v = bare(s);
                v.retain(|e| e.1 == EventKind::Note);
                sorted(&mut v);
                v
            };
            assert_eq!(notes(&made.song), notes(song), "{path} {n} as clips");
            assert_eq!(made.song.tempo, song.tempo);
            assert_eq!(loops(&made.song), loops(song), "{path} {n} as clips");
            for c in channels {
                let first = |s| instruments::of_channel(s, c);
                assert_eq!(first(&made.song), first(song), "{path} {n} channel {c}");
            }
        }
        let (name, kit) = st.song_kit(e, count - 1).unwrap();
        println!("{name}: {} bytes", kit.len());
        assert!(kit.starts_with(b"PK"));
    }
}
