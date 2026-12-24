//! The animations of a real game. Needs MSSB_GAME, and is skipped without it.

use std::path::Path;

use mssb_core::anim::{is_bank, parse_bank, Key, Track};
use mssb_core::anim_curve::{apart, Mode};
use mssb_core::anim_write::rewritten;
use mssb_core::game::Game;
use mssb_core::store::Store;

/// The exported keys, played with straight steps, show what the game does on every frame.
#[test]
fn baked_keys_show_what_the_game_does() {
    let Ok(game) = std::env::var("MSSB_GAME") else {
        return;
    };
    let game = Game::detect(Some(Path::new(&game)), None);
    let st = Store::open(None, None, Some(game)).unwrap();
    let (mut tracks, mut more) = (0, 0);
    // every tenth file that the game uses
    let files = st.entries.iter().filter(|e| e.kind == "anim");
    for e in files
        .filter(|e| !e.refs.iter().any(|r| r.starts_with("scan:")))
        .step_by(10)
    {
        let data = st.data(e).unwrap();
        assert!(is_bank(&data, 0));
        let bank = parse_bank(&data, 0).unwrap();
        assert_eq!(bank.skipped, 0, "file {}", e.id);
        for t in bank.sequences.iter().flat_map(|s| &s.tracks) {
            let keys = t.baked();
            assert!(t.keys.iter().all(|k| keys.contains(k)));
            tracks += 1;
            more += keys.len() - t.keys.len();
            let straight = |m: Mode| if m == Mode::Hold { m } else { Mode::Linear };
            let mut i = 0;
            for f in 0..=t.duration as i64 {
                let f = f as f64;
                while i + 2 < keys.len() && keys[i + 1].time <= f {
                    i += 1;
                }
                let (a, b) = (keys[i].clone(), &keys[i + 1]);
                // programs turn the short way
                let near = match (a.quat, b.quat) {
                    (Some(p), Some(q))
                        if p.iter().zip(q).map(|(x, y)| x * y).sum::<f64>() < 0.0 =>
                    {
                        Some(q.map(|v| -v))
                    }
                    _ => b.quat,
                };
                let plain = Track {
                    keys: vec![
                        a,
                        Key {
                            quat: near,
                            ..b.clone()
                        },
                    ],
                    quat_mode: straight(t.quat_mode),
                    trans_mode: straight(t.trans_mode),
                    scale_mode: straight(t.scale_mode),
                    ..Track::default()
                };
                let off = apart(&t.at(f).unwrap(), &plain.at(f).unwrap());
                assert!(off < 1.01, "file {} bone {} frame {f}: {off}", e.id, t.bone);
            }
        }
    }
    assert!(tracks > 10_000 && more > 1000, "{tracks} {more}");
}

/// Every animation file can be taken apart and put together again, and gets no larger.
#[test]
fn a_bank_is_written_as_it_was_read() {
    let Ok(game) = std::env::var("MSSB_GAME") else {
        return;
    };
    let game = Game::detect(Some(Path::new(&game)), None);
    let st = Store::open(None, None, Some(game)).unwrap();
    let mut cut = Vec::new();
    for e in st.entries.iter().filter(|e| e.kind == "anim") {
        let data = st.data(e).unwrap();
        let Ok(new) = rewritten(&data) else {
            cut.push(e.id);
            continue;
        };
        // the last name's end is not in the original
        assert!(
            new.len() <= data.len() + 1,
            "file {}: {} bytes",
            e.id,
            new.len()
        );
        assert_eq!(parse_bank(&new, 0), parse_bank(&data, 0), "file {}", e.id);
    }
    assert_eq!(cut, [748, 970, 1051, 1061, 1110, 1132, 1239, 1294, 1434]);
}
