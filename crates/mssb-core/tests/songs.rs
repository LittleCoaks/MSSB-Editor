//! The sequenced songs of a real game. Needs MSSB_GAME, and is skipped without it.

use std::path::Path;

use mssb_core::game::Game;
use mssb_core::player::KNOWN;
use mssb_core::song::{parse_songs, EventKind};
use mssb_core::store::Store;

/// The game plays the songs with instruments that the songs' own notes ask for.
#[test]
fn every_note_has_an_instrument() {
    let Ok(game) = std::env::var("MSSB_GAME") else {
        return;
    };
    let game = Game::detect(Some(Path::new(&game)), None);
    let st = Store::open(None, None, Some(game)).unwrap();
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
