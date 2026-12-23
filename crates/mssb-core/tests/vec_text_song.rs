//! Checks text.rs and song.rs against outputs the Python backend saved from the
//! retail disc (text-song-vectors/make_vectors.py, outside the repo).
//! Gated on MSSB_VECTORS: the folder that script writes (skipped when unset).

use std::fs;
use std::path::{Path, PathBuf};

use mssb_core::{song, text};
use serde_json::{json, Value};
use sha1::{Digest, Sha1};

fn vectors() -> Option<PathBuf> {
    std::env::var_os("MSSB_VECTORS").map(PathBuf::from)
}

fn read_json(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).expect("read vector")).expect("parse vector JSON")
}

fn ids(v: &Value) -> Vec<u64> {
    v.as_array()
        .expect("id list")
        .iter()
        .map(|x| x.as_u64().expect("id"))
        .collect()
}

fn sha1_hex(bytes: &[u8]) -> String {
    Sha1::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[test]
fn text_vectors() {
    let Some(root) = vectors() else { return };
    let dir = root.join("text");

    let index = read_json(&dir.join("is_table.json"));
    let true_ids = ids(&index["true_ids"]);
    let saved = ids(&index["saved_ids"]);
    let mut checked_json = 0;
    for id in &saved {
        let data = fs::read(dir.join(format!("{id}.bin"))).expect("read table");
        assert_eq!(
            text::is_table(&data),
            true_ids.contains(id),
            "is_table on entry {id}"
        );
        let json_path = dir.join(format!("{id}.json"));
        if !json_path.exists() {
            continue;
        }
        let want = read_json(&json_path);
        let got = text::strings(&data, text::Script::Latin).expect("strings");
        assert_eq!(
            serde_json::to_value(&got).unwrap(),
            want["strings"],
            "strings of entry {id}"
        );
        assert_eq!(
            text::as_text(&data, text::Script::Latin).unwrap(),
            want["as_text"].as_str().unwrap(),
            "as_text of entry {id}"
        );
        let codes = text::codes_of(&data).unwrap();
        let bank0 = text::is_bank0(&codes);
        assert_eq!(json!(bank0), want["is_bank0"], "is_bank0 of entry {id}");
        let remap = if bank0 {
            json!(text::remap_table(&codes).unwrap())
        } else {
            Value::Null
        };
        assert_eq!(remap, want["remap_table"], "remap_table of entry {id}");
        checked_json += 1;
    }

    let words = read_json(&dir.join("words.json"));
    let words = words.as_array().expect("words");
    assert_eq!(words.len(), 0x10000);
    for (w, pair) in words.iter().enumerate() {
        let w = w as u16;
        let name = text::control_name(w).map_or(Value::Null, Value::String);
        assert_eq!(name, pair[0], "control_name({w:#06x})");
        // the Python decoder had these signs in the wrong places
        if (0x3B..0x60).contains(&w) && !(0x3E..=0x57).contains(&w) {
            continue;
        }
        let glyph = text::glyph(w).map_or(Value::Null, |c| Value::String(c.to_string()));
        assert_eq!(glyph, pair[1], "glyph({w:#06x})");
    }
    println!(
        "text vectors: {} tables saved, {} with JSON, {} is_table true of {} entries, 65536 words",
        saved.len(),
        checked_json,
        true_ids.len(),
        index["entries"]
    );
}

fn kind_name(k: song::EventKind) -> &'static str {
    match k {
        song::EventKind::Note => "note",
        song::EventKind::Program => "program",
        song::EventKind::Control => "control",
    }
}

#[test]
fn song_vectors() {
    let Some(root) = vectors() else { return };
    let dir = root.join("songs");

    let mut files: Vec<PathBuf> = fs::read_dir(&dir)
        .expect("songs folder")
        .map(|e| e.expect("dir entry").path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    files.sort();
    let mut songs_checked = 0;
    for path in &files {
        let id = path.file_stem().unwrap().to_string_lossy().into_owned();
        let data = fs::read(dir.join(format!("{id}.bin"))).expect("read container");
        let want = read_json(path);

        assert_eq!(
            song::song_offsets(&data).unwrap(),
            want["offsets"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_u64().unwrap() as usize)
                .collect::<Vec<_>>(),
            "song_offsets of entry {id}"
        );
        let songs = song::parse_songs(&data).expect("parse_songs");
        let want_songs = want["songs"].as_array().unwrap();
        assert_eq!(songs.len(), want_songs.len(), "song count of entry {id}");
        for (s, w) in songs.iter().zip(want_songs) {
            let at = format!("entry {id} song {}", w["n"]);
            assert_eq!(
                s.offset as u64,
                w["offset"].as_u64().unwrap(),
                "{at} offset"
            );
            assert_eq!(s.bpm as u64, w["bpm"].as_u64().unwrap(), "{at} bpm");
            assert_eq!(
                s.track_count as u64,
                w["track_count"].as_u64().unwrap(),
                "{at} tracks"
            );
            assert_eq!(s.notes() as u64, w["notes"].as_u64().unwrap(), "{at} notes");
            assert_eq!(s.ticks(), w["ticks"].as_i64().unwrap(), "{at} ticks");
            assert_eq!(
                s.seconds().to_bits(),
                w["seconds_bits"].as_u64().unwrap(),
                "{at} seconds"
            );
            assert_eq!(json!(s.tempo), w["tempo"], "{at} tempo");
            assert_eq!(json!(s.channels), w["channels"], "{at} channels");
            let events: Vec<Value> = s
                .events
                .iter()
                .map(|e| json!([e.time, kind_name(e.kind), e.channel, e.a, e.b, e.length]))
                .collect();
            assert_eq!(Value::Array(events), w["events"], "{at} events");

            let name = w["midi_name"].as_str().unwrap();
            match w.get("midi_sha1") {
                Some(sha) => {
                    let mid = song::to_midi(s, name).expect("to_midi");
                    assert_eq!(json!(sha1_hex(&mid)), *sha, "{at} MIDI sha1");
                }
                None => assert!(
                    song::to_midi(s, name).is_err(),
                    "{at}: Python raised {} on MIDI export",
                    w["midi_error"]
                ),
            }
            songs_checked += 1;
        }
    }
    println!(
        "song vectors: {} containers, {} songs",
        files.len(),
        songs_checked
    );
}
