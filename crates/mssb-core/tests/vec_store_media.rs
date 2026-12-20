//! Checks store/media.rs (the Store's text, texture, thumbnail, audio, song,
//! soundfont, extraction and index methods) against the Python backend
//! (zzzzdat/store.py).
//!
//! Reads the folder named by `MSSB_VECTORS`, written by `store-media-vectors/gen.py`
//! outside this repo from the retail disc:
//!
//! - `meta.json`, `names.json`, `tex.json`, `thumb.json`, `text_png.json`,
//!   `text_search.json`, `dolphin.json`, `zip.json`, `soundfont.json`,
//!   `audio.json`, `songs.json`, `rebuild.json`.
//!
//! Set `MSSB_EDITOR_HOME` to a scratch folder when running this, so the caches go
//! there and not into the user's app data. The test returns early when the
//! variable is unset, so CI skips it.
//!
//! Everything runs in one test: the Store sets the table addresses as global state
//! (`layout::use_layout`), which tests in one binary must not share.

use std::fs;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use mssb_core::game::Game;
use mssb_core::index::Entry;
use mssb_core::store::Store;
use serde_json::{json, Value};
use sha1::{Digest, Sha1};

fn vectors() -> Option<PathBuf> {
    match std::env::var_os("MSSB_VECTORS") {
        Some(p) => Some(PathBuf::from(p)),
        None => {
            eprintln!("MSSB_VECTORS not set; skipping");
            None
        }
    }
}

fn read_json(dir: &Path, name: &str) -> Value {
    let text = fs::read_to_string(dir.join(name)).unwrap_or_else(|e| panic!("{name}: {e}"));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{name}: {e}"))
}

/// sha1 as lowercase hex, as Python's `hashlib.sha1(...).hexdigest()`.
fn sha(bytes: &[u8]) -> String {
    Sha1::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The RGBA pixels of a PNG written by us (8-bit RGBA, as `gx::to_png` writes).
fn png_rgba(png: &[u8]) -> (usize, usize, Vec<u8>) {
    let mut reader = png::Decoder::new(Cursor::new(png))
        .read_info()
        .expect("png header");
    let mut buf = vec![0; reader.output_buffer_size().expect("png buffer size")];
    let info = reader.next_frame(&mut buf).expect("png frame");
    buf.truncate(info.buffer_size());
    (info.width as usize, info.height as usize, buf)
}

fn int(v: &Value, k: &str) -> u64 {
    v[k].as_u64()
        .unwrap_or_else(|| panic!("{k} is not a number in {v}"))
}

fn text(v: &Value, k: &str) -> String {
    v[k].as_str()
        .unwrap_or_else(|| panic!("{k} is not a string in {v}"))
        .to_string()
}

fn entry(store: &Store, id: u64) -> &Entry {
    store.by_id(id).unwrap_or_else(|| panic!("no entry {id}"))
}

fn open(game_path: &str) -> Store {
    let game = Game::detect(Some(Path::new(game_path)), None);
    Store::open(None, None, Some(game)).expect("Store::open")
}

fn check_textures(store: &Store, dir: &Path) {
    let tex = read_json(dir, "tex.json");
    let mut exact = 0;
    let items = tex["items"].as_array().unwrap();
    for it in items {
        let e = entry(store, int(it, "id"));
        let n = int(it, "n") as usize;
        let ctx = format!("texture {} of {}", n, e.id);
        let png = store.texture_png(e, n).expect(&ctx);
        // the bytes when they match, else the decoded pixels
        if sha(&png) == text(it, "png_sha1") {
            exact += 1;
        }
        let (w, h, rgba) = png_rgba(&png);
        assert_eq!(
            (w as u64, h as u64),
            (int(it, "w"), int(it, "h")),
            "size: {ctx}"
        );
        assert_eq!(sha(&rgba), text(it, "rgba_sha1"), "pixels: {ctx}");
    }
    println!(
        "textures: {} checked by pixels ({} formats, {} textures in the disc); {} PNG files identical byte for byte",
        items.len(),
        tex["formats"].as_array().unwrap().len(),
        tex["textures_total"],
        exact
    );
}

fn check_thumbs(store: &Store, dir: &Path) {
    let th = read_json(dir, "thumb.json");
    let mut exact = 0;
    let items = th["items"].as_array().unwrap();
    for it in items {
        let e = entry(store, int(it, "id"));
        let png = store
            .thumb_png(e, true)
            .expect("thumb_png")
            .expect("thumb_png(build) gives a PNG");
        let ctx = format!("thumb of {}", e.id);
        if sha(&png) == text(it, "png_sha1") {
            exact += 1;
        }
        let (w, h, rgba) = png_rgba(&png);
        assert_eq!(
            (w as u64, h as u64),
            (int(it, "w"), int(it, "h")),
            "size: {ctx}"
        );
        assert_eq!(sha(&rgba), text(it, "rgba_sha1"), "pixels: {ctx}");
    }
    println!(
        "thumbs: {} of {} PNGs identical to Python",
        exact,
        items.len()
    );
}

fn check_text_png(store: &Store, dir: &Path) {
    let tp = read_json(dir, "text_png.json");
    let items = tp["items"].as_array().unwrap();
    let mut exact = 0;
    let mut errors = 0;
    for it in items {
        let e = entry(store, int(it, "entry"));
        let n = int(it, "n") as usize;
        let style = int(it, "style") as usize;
        let colour = int(it, "colour") as u32;
        let ctx = format!("string {n} of {} style {style} colour {colour:#x}", e.id);
        if it.get("error").is_some() {
            errors += 1;
            assert!(
                store.text_png(e, n, style, colour).is_err(),
                "Python raised, Rust did not: {ctx}"
            );
            continue;
        }
        let png = store
            .text_png(e, n, style, colour)
            .unwrap_or_else(|err| panic!("{ctx}: {err}"));
        if sha(&png) == text(it, "png_sha1") {
            exact += 1;
        }
        let (w, h, rgba) = png_rgba(&png);
        assert_eq!(
            (w as u64, h as u64),
            (int(it, "w"), int(it, "h")),
            "size: {ctx}"
        );
        assert_eq!(sha(&rgba), text(it, "rgba_sha1"), "pixels: {ctx}");
    }
    println!(
        "text_png: {} strings checked ({} identical PNG files, {} Python errors matched)",
        items.len() - errors,
        exact,
        errors
    );
}

fn check_text_search(store: &Store, dir: &Path) {
    let recs = read_json(dir, "text_search.json");
    let recs = recs.as_array().unwrap();
    for r in recs {
        let q = text(r, "q");
        let limit = int(r, "limit") as usize;
        let hits = store.text_search(&q, limit).expect("text_search");
        let got: Vec<Value> = hits.iter().map(|h| json!([h.entry, h.n, h.text])).collect();
        assert_eq!(
            Value::Array(got),
            r["hits"],
            "text_search {q:?} limit {limit}"
        );
    }
    println!("text_search: {} queries match", recs.len());
}

fn check_dolphin(store: &Store, dir: &Path) {
    let dn = read_json(dir, "dolphin.json");
    assert_eq!(dn["dolphin_id"], json!(store.dolphin_id()));
    let items = dn["items"].as_object().unwrap();
    for (id, want) in items {
        let e = entry(store, id.parse().unwrap());
        let got = store.dolphin_names(e).expect("dolphin_names");
        assert_eq!(json!(got), *want, "dolphin names of {id}");
    }
    println!("dolphin_names: {} entries match", items.len());
}

fn check_zip(store: &Store, dir: &Path) {
    let zips = read_json(dir, "zip.json");
    let zips = zips.as_array().unwrap();
    for z in zips {
        let e = entry(store, int(z, "id"));
        let dolphin = z["dolphin"].as_bool().unwrap();
        let bytes = store.textures_zip(e, dolphin).expect("textures_zip");
        let mut za = zip::ZipArchive::new(Cursor::new(bytes)).expect("zip");
        let mut names = Vec::new();
        let mut hashes = Vec::new();
        for i in 0..za.len() {
            let mut f = za.by_index(i).expect("zip member");
            let mut buf = Vec::new();
            f.read_to_end(&mut buf).expect("zip read");
            names.push(f.name().to_string());
            // the decoded pixels: the PNG bytes differ in their deflate stream
            hashes.push(sha(&png_rgba(&buf).2));
        }
        assert_eq!(json!(names), z["names"], "zip names of {}", e.id);
        assert_eq!(json!(hashes), z["rgba_sha1s"], "zip contents of {}", e.id);
    }
    println!("textures_zip: {} archives match", zips.len());
}

fn check_soundfont(store: &Store, dir: &Path) {
    let sf = read_json(dir, "soundfont.json");
    let items = sf.as_array().unwrap();
    for it in items {
        let e = entry(store, int(it, "id"));
        let b = store.soundfont(e).expect("soundfont");
        assert_eq!(
            b.len() as u64,
            int(it, "len"),
            "soundfont length of {}",
            e.id
        );
        assert_eq!(sha(&b), text(it, "sha1"), "soundfont of {}", e.id);
    }
    println!("soundfont: {} groups match", items.len());
}

fn check_names(store: &Store, dir: &Path) {
    let names = read_json(dir, "names.json");
    let map = names.as_object().unwrap();
    for (id, want) in map {
        let e = entry(store, id.parse().unwrap());
        assert_eq!(
            store.file_name(e, None),
            text(want, "name"),
            "file_name {id}"
        );
        assert_eq!(
            store.file_name(e, Some("bin")),
            text(want, "bin"),
            "file_name {id} bin"
        );
    }
    println!("file_name: {} entries match", map.len());
}

fn check_audio(store: &Store, dir: &Path) {
    let au = read_json(dir, "audio.json");
    let items = au["items"].as_array().unwrap();
    let mut streams = 0;
    let mut stereo = 0;
    for it in items {
        if it.get("stereo").is_some() {
            let e = entry(store, int(it, "id"));
            let n = int(it, "stereo") as usize;
            let st = store.stereo_wav(e, n).expect("stereo_wav");
            assert_eq!(
                st.len() as u64,
                int(it, "len"),
                "stereo length {}/{n}",
                e.id
            );
            assert_eq!(sha(&st), text(it, "sha1"), "stereo {}/{n}", e.id);
            stereo += 1;
            continue;
        }
        let e = entry(store, int(it, "id"));
        let n = int(it, "n") as usize;
        let ctx = format!("audio {}/{n} ({})", e.id, text(it, "kind"));
        let w = store.wav(e, n, None).expect(&ctx);
        assert_eq!(w.len() as u64, int(it, "wav_len"), "wav length: {ctx}");
        assert_eq!(sha(&w), text(it, "sha1"), "wav bytes: {ctx}");
        assert_eq!(
            store.wav_size(e, n, None).expect("wav_size") as u64,
            int(it, "wav_size"),
            "wav_size: {ctx}"
        );
        let mut streamed = Vec::new();
        store
            .wav_stream(e, n, None)
            .expect("wav_stream")
            .read_to_end(&mut streamed)
            .expect("read wav_stream");
        assert_eq!(sha(&streamed), text(it, "stream_sha1"), "wav_stream: {ctx}");
        if it.get("sec1_sha1").is_some() {
            let s1 = store.wav(e, 0, Some(1.0)).expect("wav 1 s");
            assert_eq!(sha(&s1), text(it, "sec1_sha1"), "wav 1 s: {ctx}");
            assert_eq!(
                store.wav_size(e, 0, Some(1.0)).expect("wav_size 1 s") as u64,
                int(it, "sec1_size"),
                "wav_size 1 s: {ctx}"
            );
        }
        streams += 1;
    }
    println!(
        "audio: {} streams and {} stereo pairs match ({} audio entries)",
        streams,
        stereo,
        au["audio_entries"].as_array().unwrap().len()
    );
}

fn check_songs(store: &Store, dir: &Path) {
    let songs = read_json(dir, "songs.json");
    let items = songs.as_array().unwrap();
    let mut n_songs = 0;
    let mut n_mix = 0;
    for it in items {
        let e = entry(store, int(it, "id"));
        for m in it["midi"].as_array().unwrap() {
            let n = int(m, "n") as usize;
            let b = store.midi(e, n).expect("midi");
            assert_eq!(b.len() as u64, int(m, "len"), "midi length {}/{n}", e.id);
            assert_eq!(sha(&b), text(m, "sha1"), "midi {}/{n}", e.id);
        }
        for w in it["song_wav"].as_array().unwrap() {
            let n = int(w, "n") as usize;
            let b: Arc<Vec<u8>> = store.song_wav(e, n).expect("song_wav");
            assert_eq!(
                b.len() as u64,
                int(w, "len"),
                "song_wav length {}/{n}",
                e.id
            );
            assert_eq!(sha(&b), text(w, "sha1"), "song_wav {}/{n}", e.id);
            n_songs += 1;
        }
        for m in it["mix"].as_array().unwrap() {
            let ns: Vec<usize> = m["ns"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_u64().unwrap() as usize)
                .collect();
            let loops = int(m, "loops") as i64;
            let b = store.song_mix_wav(e, &ns, loops).expect("song_mix_wav");
            assert_eq!(b.len() as u64, int(m, "len"), "mix length {}/{ns:?}", e.id);
            assert_eq!(sha(&b), text(m, "sha1"), "mix {}/{ns:?} x{loops}", e.id);
            n_mix += 1;
        }
    }
    println!(
        "songs: {} song entries, {} songs, {} mixes match",
        items.len(),
        n_songs,
        n_mix
    );
}

/// The index rows the rebuild vector records, from one entry.
fn index_row(e: &Entry) -> Value {
    json!({
        "id": e.id, "offset": e.offset, "disc_size": e.disc_size, "size": e.size,
        "flags": e.flags, "lookback_bits": e.lookback_bits, "repeat_bits": e.repeat_bits,
        "name": e.name, "refs": e.refs, "archive": e.archive, "kind": e.kind,
        "ntex": e.ntex, "nsec": e.nsec, "naud": e.naud, "label": e.label,
        "names": e.names, "known": e.known, "thumb": e.thumb, "twin": e.twin,
        "tag": e.tag, "category": e.category,
    })
}

/// Python's log lines with the timings and the index path made fixed.
fn norm_log(line: &str, path: &str) -> String {
    let mut out = String::new();
    let mut rest = line;
    while let Some(i) = rest.find('(') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        let digits = after.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits > 0 && after[digits..].starts_with("s)") {
            out.push_str("(Ns)");
            rest = &after[digits + 2..];
        } else {
            out.push('(');
            rest = after;
        }
    }
    out.push_str(rest);
    out.replace(path, "<index>")
}

fn check_rebuild(store: &Store, dir: &Path, disc: &str) {
    let want = read_json(dir, "rebuild.json");
    let scratch = std::env::temp_dir().join(format!("mssb-vec-rebuild-{}", std::process::id()));
    fs::create_dir_all(&scratch).expect("scratch dir");
    let copy = scratch.join("GYQE01.json");
    fs::copy(&store.index_path, &copy).expect("copy shipped index");
    let mut st = Store::open(
        Some(copy.clone()),
        None,
        Some(Game::detect(Some(Path::new(disc)), None)),
    )
    .expect("open scratch index");
    let mut logs = Vec::new();
    st.rebuild_index(true, true, true, &mut |m| logs.push(m.to_string()))
        .expect("rebuild_index");
    let copy_text = copy.display().to_string();
    let logs: Vec<String> = logs.iter().map(|l| norm_log(l, &copy_text)).collect();
    let want_logs: Vec<String> = want["logs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    let entry_errors = |v: &[String]| v.iter().filter(|l| l.starts_with("  entry ")).count();
    println!(
        "rebuild_index: {} log lines (Python {}), {} entry error lines (Python {})",
        logs.len(),
        want_logs.len(),
        entry_errors(&logs),
        entry_errors(&want_logs)
    );
    let got_rows: Vec<Value> = st.entries.iter().map(index_row).collect();
    let want_rows = want["entries"].as_array().unwrap();
    assert_eq!(got_rows.len(), want_rows.len(), "entry count after rebuild");
    for (g, w) in got_rows.iter().zip(want_rows) {
        assert_eq!(g, w, "index row {}", g["id"]);
    }
    // the "wrote" line names the scratch path, which differs between the two runs
    let keep = |l: &&String| !l.starts_with("  entry ") && !l.starts_with("wrote ");
    let want_stripped: Vec<&String> = want_logs.iter().filter(keep).collect();
    let got_stripped: Vec<&String> = logs.iter().filter(keep).collect();
    assert_eq!(got_stripped, want_stripped, "rebuild_index log lines");
    println!(
        "rebuild_index: {} entries match Python (Python's rebuild equal to the shipped index: {})",
        got_rows.len(),
        want["equal_to_shipped"]
    );
    let _ = fs::remove_dir_all(&scratch);
}

#[test]
fn store_media_matches_python() {
    let Some(dir) = vectors() else { return };
    let meta = read_json(&dir, "meta.json");
    let disc = meta["disc"].as_str().unwrap().to_string();
    let store = open(&disc);
    assert_eq!(
        store.entries.len() as u64,
        meta["entries"].as_u64().unwrap(),
        "entry count"
    );
    check_names(&store, &dir);
    check_textures(&store, &dir);
    check_thumbs(&store, &dir);
    check_text_png(&store, &dir);
    check_text_search(&store, &dir);
    check_dolphin(&store, &dir);
    check_zip(&store, &dir);
    check_soundfont(&store, &dir);
    check_audio(&store, &dir);
    check_songs(&store, &dir);
    check_rebuild(&store, &dir, &disc);
}
