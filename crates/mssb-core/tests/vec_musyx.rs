//! Checks musyx.rs, sf2.rs and render.rs against vectors saved from the Python
//! backend (see crates/PORTING.md). Set `MSSB_VECTORS` to the folder holding
//! `manifest.json`; without it the test does nothing.
//!
//! Checked: every MusyX group (the parsed group as JSON, the sfx stream lists,
//! the WAV of every stream and of the first three streams at 2 s, the
//! SoundFont), the instrument bank, and every song container (each song's
//! render and the layered mixes).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use mssb_core::musyx;
use mssb_core::render::{self, Bank, OUT_RATE};
use mssb_core::sf2;
use mssb_core::song::{self, Song};
use serde_json::Value;
use sha1::{Digest, Sha1};

fn hex(b: &[u8]) -> String {
    Sha1::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}

fn read(root: &Path, rel: &Value) -> Vec<u8> {
    std::fs::read(root.join(rel.as_str().expect("file name"))).expect("vector input")
}

fn items(v: &Value) -> &[Value] {
    v.as_array().map(|a| a.as_slice()).unwrap_or(&[])
}

/// The setup a song plays with, as the store picks it: the first two songs of
/// the 19-song container use MusyX song ids 19 and 20.
fn setup_for(n: usize, count: usize) -> Option<u16> {
    if count == 19 {
        match n {
            0 => Some(19),
            1 => Some(20),
            _ => None,
        }
    } else {
        None
    }
}

#[test]
fn matches_python_vectors() {
    let Some(root) = std::env::var_os("MSSB_VECTORS").map(PathBuf::from) else {
        return;
    };
    let manifest: Value =
        serde_json::from_slice(&std::fs::read(root.join("manifest.json")).expect("manifest.json"))
            .unwrap();

    let (mut n_groups, mut n_streams, mut n_2s, mut n_sfx, mut n_sf2) = (0, 0, 0, 0, 0);
    for g in items(&manifest["groups"]) {
        let data = read(&root, &g["file"]);
        let id = g["id"].as_u64().unwrap();
        let grp = musyx::parse_group(&data)
            .unwrap()
            .unwrap_or_else(|| panic!("group {id} did not parse"));
        assert_eq!(
            serde_json::to_value(&grp).unwrap(),
            g["group"],
            "group {id} parse"
        );
        n_groups += 1;

        // each sfx's stream list: the stream index of each of its samples
        let stream_of: HashMap<u16, usize> = grp
            .samples
            .iter()
            .enumerate()
            .map(|(n, s)| (s.id, n))
            .collect();
        let infos = items(&g["sfx_info"]);
        assert_eq!(infos.len(), grp.sfx.len(), "group {id} sfx count");
        for (f, info) in grp.sfx.iter().zip(infos) {
            let got: Vec<u64> = f
                .samples
                .iter()
                .filter_map(|s| stream_of.get(s).map(|&n| n as u64))
                .collect();
            let want: Vec<u64> = info["streams"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_u64().unwrap())
                .collect();
            assert_eq!(got, want, "group {id} sfx {:#x} streams", f.id);
            n_sfx += 1;
        }

        for (n, want) in items(&g["stream_sha1"]).iter().enumerate() {
            let w = musyx::wav(&data, &grp, &grp.samples[n], None).unwrap();
            assert_eq!(hex(&w), want.as_str().unwrap(), "group {id} stream {n}");
            n_streams += 1;
        }
        for (k, want) in g["stream_2s_sha1"].as_object().unwrap() {
            let n: usize = k.parse().unwrap();
            let w = musyx::wav(&data, &grp, &grp.samples[n], Some(2.0)).unwrap();
            assert_eq!(
                hex(&w),
                want.as_str().unwrap(),
                "group {id} stream {n} at 2 s"
            );
            n_2s += 1;
        }

        let name = g["sf2_name"].as_str().unwrap();
        let font = sf2::build(&data, name).unwrap();
        assert_eq!(
            hex(&font),
            g["sf2_sha1"].as_str().unwrap(),
            "group {id} soundfont"
        );
        n_sf2 += 1;
    }

    let mut n_songs = 0;
    let mut n_mixes = 0;
    if !manifest["bank"].is_null() {
        let bank_bytes = read(&root, &manifest["bank"]["file"]);
        let mut bank = Bank::new(&bank_bytes).unwrap();
        for rec in items(&manifest["songs"]) {
            let data = read(&root, &rec["file"]);
            let songs: Vec<Song> = song::parse_songs(&data).unwrap();
            let count = rec["count"].as_u64().unwrap() as usize;
            assert_eq!(songs.len(), count, "song container {}", rec["id"]);
            for (n, want) in items(&rec["song_sha1"]).iter().enumerate() {
                let w =
                    render::render(&songs[n], &mut bank, OUT_RATE, setup_for(n, count)).unwrap();
                assert_eq!(hex(&w), want.as_str().unwrap(), "song {} #{n}", rec["id"]);
                n_songs += 1;
            }
            for mix in items(&rec["mix"]) {
                let ns: Vec<usize> = mix["ns"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_u64().unwrap() as usize)
                    .collect();
                let loops = mix["loops"].as_i64().unwrap();
                let parts: Vec<(Song, Option<u16>)> = ns
                    .iter()
                    .map(|&n| (songs[n].clone(), setup_for(n, count)))
                    .collect();
                let w = render::render_layered(&parts, &mut bank, OUT_RATE, loops).unwrap();
                assert_eq!(
                    hex(&w),
                    mix["sha1"].as_str().unwrap(),
                    "mix {:?} x{loops}",
                    ns
                );
                n_mixes += 1;
            }
        }
    }

    eprintln!(
        "musyx vectors: {n_groups} groups, {n_streams} streams, {n_2s} streams at 2 s, \
         {n_sfx} sfx stream lists, {n_sf2} soundfonts, {n_songs} songs, {n_mixes} mixes: all match"
    );
}
