//! Saves every movie of the game as an MP4 through the app's routes, at full length and without
//! ffmpeg, which gives the largest files (the intro's is over 1 GB).
//!
//! Skips unless `MSSB_GAME` names a disc image. It needs about 4 GB of free disk space for a
//! moment. Run it in release:
//! `MSSB_GAME=... cargo test --release -p mssb-editor --test movie_export`.

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::time::Duration;

use mssb_editor::app_ctx;
use mssb_editor::http::{Req, Resp};
use mssb_editor::routes;
use serde_json::Value;

fn send(method: &str, path: &str) -> (u16, Value) {
    let request = tauri::http::Request::builder()
        .method(method)
        .uri(path)
        .body(Vec::new())
        .unwrap();
    let r =
        routes::dispatch(app_ctx(), &Req::from_http(&request)).unwrap_or_else(|e| Resp::error(&e));
    (r.status, serde_json::from_slice(&r.body).unwrap())
}

fn ok(method: &str, path: &str) -> Value {
    let (status, out) = send(method, path);
    assert_eq!(status, 200, "{path}: {out}");
    out
}

/// Starts a job and waits for its result.
fn job(path: &str) -> Value {
    let id = ok("POST", path)["job"].as_str().unwrap().to_string();
    loop {
        let j = ok("GET", &format!("/api/job/{id}"));
        match j["state"].as_str().unwrap() {
            "running" => std::thread::sleep(Duration::from_millis(50)),
            "done" => return j["result"].clone(),
            _ => panic!("{path}: {j}"),
        }
    }
}

fn be32(b: &[u8], at: usize) -> usize {
    u32::from_be_bytes(b[at..at + 4].try_into().unwrap()) as usize
}

/// The `moov` box of an MP4, after a check that the boxes fill the file exactly.
fn moov(path: &Path) -> Vec<u8> {
    let mut f = File::open(path).unwrap();
    let end = f.metadata().unwrap().len();
    let (mut at, mut found) = (0u64, Vec::new());
    while at < end {
        let mut head = [0; 16];
        f.seek(SeekFrom::Start(at)).unwrap();
        f.read_exact(&mut head).unwrap();
        let size = match be32(&head, 0) {
            1 => u64::from_be_bytes(head[8..].try_into().unwrap()),
            n => n as u64,
        };
        assert!(size >= 8, "a box of {size} bytes at {at}");
        if &head[4..8] == b"moov" {
            found = vec![0; size as usize];
            f.seek(SeekFrom::Start(at)).unwrap();
            f.read_exact(&mut found).unwrap();
        }
        at += size;
    }
    assert_eq!(at, end, "the last box ends with the file");
    found
}

#[test]
fn every_movie_can_be_saved_as_an_mp4() {
    let Some(game) = std::env::var_os("MSSB_GAME") else {
        eprintln!("skipped: MSSB_GAME is not set");
        return;
    };
    let dir = std::env::temp_dir().join(format!("mssb-movie-export-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let config = serde_json::json!({ "game": Path::new(&game) });
    fs::write(dir.join("config.json"), config.to_string()).unwrap();
    std::env::set_var("MSSB_EDITOR_HOME", &dir);
    std::env::set_var("PATH", ""); // no ffmpeg

    let entries = ok("GET", "/api/index");
    let movies: Vec<&Value> = entries["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "hvqm4")
        .collect();
    assert_eq!(movies.len(), 3);
    let mut longest = 0;
    for e in movies {
        let at = format!("/api/entry/{}/movie", e["id"]);
        job(&format!("{at}/prepare"));
        let info = ok("GET", &at);
        if info["ffmpeg"] == true {
            eprintln!("skipped: ffmpeg is beside the app");
            return;
        }
        // a stopped one leaves nothing, and the next one works
        let id = ok("POST", &format!("{at}/mp4"))["job"].clone();
        let id = id.as_str().unwrap();
        ok("POST", &format!("/api/job/{id}/cancel"));
        let state = loop {
            let j = ok("GET", &format!("/api/job/{id}"));
            match j["state"].as_str().unwrap() {
                "running" => std::thread::sleep(Duration::from_millis(20)),
                _ => break j["state"].clone(),
            }
        };
        assert_eq!(state, "stopped");
        let first = job(&format!("{at}/mp4"));
        let path = Path::new(first["path"].as_str().unwrap());
        let size = fs::metadata(path).unwrap().len();
        assert!(size > info["frames_size"].as_u64().unwrap());
        // the picture track's sizes, one for each frame
        let m = moov(path);
        let stsz = m.windows(4).position(|w| w == b"stsz").unwrap();
        assert_eq!(
            be32(&m, stsz + 12),
            info["frames"].as_u64().unwrap() as usize
        );

        // it isn't kept in the cache too, and a second one gets its own name
        if size < 500_000_000 {
            let again = job(&format!("{at}/mp4"));
            assert_ne!(again, first);
            fs::remove_file(again["path"].as_str().unwrap()).unwrap();
        }
        fs::remove_file(path).unwrap();
        longest = longest.max(size);
    }
    assert!(longest > 1_000_000_000, "the intro is {longest} bytes");
    let _ = fs::remove_dir_all(&dir);
}
