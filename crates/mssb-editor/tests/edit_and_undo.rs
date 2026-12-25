//! A session of edits through the app's routes: change one of everything, look at each change,
//! undo them in another order, and compare every file of the game with how it was.
//!
//! Skips unless `MSSB_GAME` names a disc image of the American release. It extracts the disc into
//! a temporary folder (0.7 GB) and edits that copy. Run it in release:
//! `MSSB_GAME=... cargo test --release -p mssb-editor --test edit_and_undo`.

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use mssb_core::game::{dump_iso, Game};
use mssb_editor::app_ctx;
use mssb_editor::http::{Req, Resp};
use mssb_editor::routes;
use serde_json::{json, Value};

fn send(method: &str, path: &str, ctype: &str, body: Vec<u8>) -> (u16, Vec<u8>) {
    let request = tauri::http::Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", ctype)
        .body(body)
        .expect("a request");
    let r =
        routes::dispatch(app_ctx(), &Req::from_http(&request)).unwrap_or_else(|e| Resp::error(&e));
    (r.status, r.body)
}

fn get(path: &str) -> Vec<u8> {
    let (status, body) = send("GET", path, "", Vec::new());
    assert_eq!(status, 200, "{path}: {}", String::from_utf8_lossy(&body));
    body
}

fn get_json(path: &str) -> Value {
    serde_json::from_slice(&get(path)).unwrap()
}

fn post(path: &str, body: &Value) -> Value {
    let (status, out) = send("POST", path, "application/json", body.to_string().into());
    assert_eq!(status, 200, "{path}: {}", String::from_utf8_lossy(&out));
    serde_json::from_slice(&out).unwrap()
}

/// Sends a form with a file, as the page does.
fn upload(path: &str, fields: &[(&str, &str)], name: &str, file: &[u8]) -> (u16, Value) {
    let mut b = Vec::new();
    for (k, v) in fields {
        b.extend(
            format!("--XX\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{v}\r\n").bytes(),
        );
    }
    let head = format!(
        "--XX\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\n\r\n"
    );
    b.extend(head.bytes());
    b.extend(file);
    b.extend(b"\r\n--XX--\r\n");
    let (status, out) = send("POST", path, "multipart/form-data; boundary=XX", b);
    (status, serde_json::from_slice(&out).unwrap())
}

fn uploaded(path: &str, fields: &[(&str, &str)], name: &str, file: &[u8]) -> Value {
    let (status, out) = upload(path, fields, name, file);
    assert_eq!(status, 200, "{path}: {out}");
    out
}

/// One colour, so it survives the game's texture compression.
fn picture(w: u32, h: u32, colour: [u8; 4]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, w, h);
    enc.set_color(png::ColorType::Rgba);
    let mut wr = enc.write_header().unwrap();
    wr.write_image_data(&colour.repeat((w * h) as usize))
        .unwrap();
    wr.finish().unwrap();
    out
}

/// The size of a PNG and the colour in its middle.
fn middle(png_file: &[u8]) -> (u32, u32, [u8; 4]) {
    let mut d = png::Decoder::new(std::io::Cursor::new(png_file));
    d.set_transformations(
        png::Transformations::normalize_to_color8() | png::Transformations::ALPHA,
    );
    let mut r = d.read_info().unwrap();
    let mut px = vec![0; r.output_buffer_size().unwrap()];
    let i = r.next_frame(&mut px).unwrap();
    let n = i.color_type.samples();
    let at = ((i.height / 2 * i.width + i.width / 2) as usize) * n;
    let p = &px[at..at + n];
    let c = if n == 4 {
        [p[0], p[1], p[2], p[3]]
    } else {
        [p[0], p[0], p[0], p[1]]
    };
    (i.width, i.height, c)
}

fn near(a: [u8; 4], b: [u8; 4]) -> bool {
    a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 8)
}

/// A square wave.
fn sound(rate: u32, seconds: f64) -> Vec<u8> {
    let n = (f64::from(rate) * seconds) as u32;
    let mut w = b"RIFF".to_vec();
    w.extend((36 + n * 2).to_le_bytes());
    w.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    w.extend(rate.to_le_bytes());
    w.extend((rate * 2).to_le_bytes());
    w.extend(b"\x02\0\x10\0data");
    w.extend((n * 2).to_le_bytes());
    for i in 0..n {
        let v: i16 = if i / 40 % 2 == 0 { 9000 } else { -9000 };
        w.extend(v.to_le_bytes());
    }
    w
}

/// Every file of the game, except the originals the editor keeps.
fn files(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut todo = vec![root.to_path_buf()];
    while let Some(dir) = todo.pop() {
        for e in fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            let name = p.file_name().unwrap().to_string_lossy().into_owned();
            if name.contains("backup") {
                continue;
            }
            if p.is_dir() {
                todo.push(p);
            } else {
                let mut b = Vec::new();
                fs::File::open(&p).unwrap().read_to_end(&mut b).unwrap();
                out.insert(p.strip_prefix(root).unwrap().to_path_buf(), b);
            }
        }
    }
    out
}

fn same_files(root: &Path, before: &BTreeMap<PathBuf, Vec<u8>>, when: &str) {
    let now = files(root);
    let names = |m: &BTreeMap<PathBuf, Vec<u8>>| m.keys().cloned().collect::<Vec<_>>();
    assert_eq!(names(before), names(&now), "{when}: the files");
    for (p, old) in before {
        let new = &now[p];
        assert!(
            new == old,
            "{when}: {} differs ({} bytes, was {})",
            p.display(),
            new.len(),
            old.len()
        );
    }
}

struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn every_kind_of_edit_can_be_undone() {
    let Ok(iso) = std::env::var("MSSB_GAME") else {
        eprintln!("MSSB_GAME not set, skipping");
        return;
    };
    let tmp = Folder(std::env::temp_dir().join(format!("mssb_undo_{}", std::process::id())));
    let game = tmp.0.join("game");
    // the app reads these; this file has one test, so nothing else is running
    std::env::set_var("MSSB_EDITOR_HOME", tmp.0.join("home"));
    let image = Game::detect(Some(Path::new(&iso)), None);
    assert!(image.iso.is_some(), "MSSB_GAME has to be a disc image here");
    dump_iso(Some(&game), None, &mut |_| {}, None, Some(&image)).unwrap();
    std::env::set_var("MSSB_GAME", &game);

    let before = files(&game);
    let modified = || get_json("/api/modified");
    let nothing = |when: &str| {
        let m = modified();
        for k in ["ids", "edited", "tables", "clones"] {
            assert_eq!(m[k], json!([]), "{when}: {k}");
        }
    };
    nothing("at the start");
    let index = get_json("/api/index");
    let index = index["entries"].as_array().unwrap();
    let id_of = |path: &str| {
        let e = index.iter().find(|e| e["path"] == path);
        e.unwrap_or_else(|| panic!("no {path}"))["id"]
            .as_u64()
            .unwrap()
    };

    // a picture of the same size, then a bigger one, which moves the file
    let red = [200, 30, 40, 255];
    // the first file: tex/hand_and_glove_textures_vssituations.dat, a name that the European
    // version doesn't have
    let hands = 0;
    let tex = format!("/api/entry/{hands}/tex/0");
    uploaded(
        &format!("{tex}/replace"),
        &[],
        "a.png",
        &picture(64, 32, red),
    );
    let (w, h, c) = middle(&get(&format!("{tex}.png")));
    assert!((w, h) == (64, 32) && near(c, red), "{w}x{h} {c:?}");
    let green = [20, 180, 60, 255];
    let big = picture(256, 128, green);
    uploaded(&format!("{tex}/replace"), &[("resize", "1")], "a.png", &big);
    let (w, h, c) = middle(&get(&format!("{tex}.png")));
    assert!((w, h) == (256, 128) && near(c, green), "{w}x{h} {c:?}");

    // a character's model has a copy in audio memory, and both change
    let mario = id_of("char/mario/model.dat");
    let copy = id_of("aram/char/mario/model.dat");
    let size = middle(&get(&format!("/api/entry/{mario}/tex/2.png")));
    let shirt = picture(size.0, size.1, red);
    uploaded(
        &format!("/api/entry/{mario}/tex/2/replace"),
        &[],
        "b.png",
        &shirt,
    );
    let data = |id: u64| get(&format!("/api/entry/{id}/data"));
    assert_eq!(data(mario), data(copy));

    // a colour's textures are in its own model too, and the game uses the ones in audio memory
    let blue = id_of("char/toad_blue/model.dat");
    let skin = id_of("aram/char/toad_blue/textures.dat");
    let tex_of = |id: u64| format!("/api/entry/{id}/tex/0");
    let first = data(skin);
    let (w, h, _) = middle(&get(&format!("{}.png", tex_of(blue))));
    let replace = |id: u64, w: u32, h: u32, c: [u8; 4]| {
        let path = format!("{}/replace", tex_of(id));
        uploaded(&path, &[("resize", "1")], "c.png", &picture(w, h, c))
    };
    let textures = |id: u64, len: usize| data(id)[0x20..0x20 + len].to_vec();
    replace(blue, w, h, red);
    assert_ne!(data(skin), first);
    assert_eq!(data(skin), textures(blue, first.len()));
    replace(skin, w, h, green);
    assert_eq!(data(skin), textures(blue, first.len()));

    // larger ones need more room in every colour's model
    let red_toad = id_of("char/toad_red/model.dat");
    let shared = id_of("aram/char/toad_red/model.dat");
    let yellow = id_of("char/toad_yellow/model.dat");
    let sizes = || [red_toad, shared, yellow, blue].map(|id| data(id).len());
    let small = sizes();
    let old_pictures = get(&format!("{}.png", tex_of(red_toad)));
    replace(blue, w * 2, h * 2, green);
    let large = sizes();
    assert!(large.iter().zip(small).all(|(a, b)| *a > b), "{large:?}");
    assert_eq!(data(red_toad), data(shared));
    assert_eq!(get(&format!("{}.png", tex_of(red_toad))), old_pictures);
    assert!(large[2] >= large[1]);
    assert_eq!(data(skin), textures(blue, data(skin).len()));
    // one that is only larger can't go back alone
    let path = format!("/api/entry/{yellow}/restore");
    let (status, out) = send("POST", &path, "", Vec::new());
    let out = String::from_utf8_lossy(&out).into_owned();
    assert!(status == 400 && out.contains("toad_blue"), "{out}");
    assert_eq!(sizes(), large);
    // without the colour that needed it, the room goes
    post(&format!("/api/entry/{skin}/restore"), &json!({}));
    assert_eq!(data(skin), first);
    assert_eq!(sizes()[..3], small[..3]);
    // an edit of the first colour's own textures stays when a colour goes back
    replace(blue, w * 2, h * 2, green);
    replace(red_toad, w, h, red);
    assert_eq!(sizes(), large);
    let own = data(red_toad);
    post(&format!("/api/entry/{blue}/restore"), &json!({}));
    assert_eq!(data(skin), first);
    assert_eq!(data(red_toad), own);
    assert_eq!(data(shared), own);

    // practice has a fixed place for each low-detail model
    let far = id_of("char/shy_guy_red/model_lod.dat");
    let mut long = data(far);
    long.extend([0; 32]);
    let (status, out) = upload(&format!("/api/entry/{far}/replace"), &[], "l.dat", &long);
    assert!(
        status == 400 && out.to_string().contains("practice"),
        "{out}"
    );

    // text, longer than it was
    let menus = id_of("text/menus.dat");
    let longer = "A much longer name than before";
    post(
        &format!("/api/entry/{menus}/text"),
        &json!({"changes": {"8": longer}}),
    );
    assert!(get_json(&format!(
        "/api/text/search?q={}",
        longer.replace(' ', "%20")
    ))
    .to_string()
    .contains(longer));

    // it moves the game's code in memory, until the text is short enough again. Only codes for
    // the American version count on where that is
    let moved = get_json("/api/moved");
    let text = |n: usize| json!({"changes": {"8": longer[..longer.len() - n]}});
    let size = data(menus).len();
    let path = format!("/api/entry/{menus}/text");
    if get_json("/api/game")["version"] == "GYQE01" {
        assert_eq!(moved["files"][0]["id"], json!(menus));
        assert_eq!(moved["total"], json!(64), "{moved}");
        let letters = moved["letters"].as_u64().unwrap() as usize;
        post(&path, &text(letters - 1));
        assert_eq!(get_json("/api/moved")["letters"], json!(1));
        post(&path, &text(letters));
    }
    assert_eq!(get_json("/api/moved"), Value::Null);
    post(&path, &json!({"changes": {"8": ""}}));
    assert_eq!(get_json("/api/moved"), Value::Null);
    post(&path, &text(0));
    assert_eq!(data(menus).len(), size);

    // the stat table, as a file
    let stats = id_of("data/character_stats_and_lineups.dat");
    let mut table = data(stats);
    table[100] ^= 1;
    uploaded(&format!("/api/entry/{stats}/replace"), &[], "c.dat", &table);
    assert_eq!(data(stats), table);

    // a value in the code
    let tables = get_json("/api/tables");
    let tables = tables["tables"].as_array().unwrap();
    let (key, old) = tables
        .iter()
        .filter_map(|t| {
            let key = format!("/api/table?key={}", t["key"].as_str()?);
            let t = get_json(&key);
            let ok = t["editable"] == json!(true) && t["locked"] == json!([]);
            let v = t["values"][0]
                .as_f64()
                .filter(|v| (0.0..100.0).contains(v))?;
            ok.then_some((key, v))
        })
        .next()
        .expect("a table of numbers");
    let t = post(&key, &json!({"changes": {"0": old + 1.0}}));
    assert_eq!(t["values"][0].as_f64(), Some(old + 1.0), "{key}");

    // one picked by its name
    let named = tables
        .iter()
        .find(|t| t["name"] == "recordsCharacterToCharID")
        .expect("a table of characters");
    let named = format!("/api/table?key={}", named["key"].as_str().unwrap());
    let t = post(&named, &json!({"changes": {"0": "CHAR_ID_LUIGI"}}));
    assert_eq!(
        (&t["values"][0], &t["original"][0]),
        (&json!(1.0), &json!(0.0))
    );
    let t = post(&named.replace("table?", "table/restore?"), &json!({}));
    assert_eq!(t["values"], t["original"]);

    // a model from its own export, twice: the file must not grow each time
    let park = id_of("stadium/mario_stadium.dat");
    let field = format!("/api/entry/{park}/model/3");
    assert_eq!(get_json(&format!("{field}/replace"))["why"], Value::Null);
    let glb = get(&format!("{field}.glb"));
    let out = uploaded(&format!("{field}/replace"), &[], "park.glb", &glb);
    assert_eq!(out["model"]["notes"], json!([]), "{out}");
    let once = data(park);
    uploaded(&format!("{field}/replace"), &[], "park.glb", &glb);
    assert_eq!(data(park), once);
    // and from the export of the new model
    let glb = get(&format!("{field}.glb"));
    let out = uploaded(&format!("{field}/replace"), &[], "park.glb", &glb);
    assert_eq!(out["model"]["notes"], json!([]), "{out}");
    // its walls and ground, twice, beside the new model
    let path = format!("/api/entry/{park}/collision");
    let glb = get(&format!("{path}.glb"));
    let out = uploaded(&format!("{path}/replace"), &[], "walls.glb", &glb);
    assert_eq!(out["collision"]["notes"], json!([]), "{out}");
    let both = data(park);
    assert_ne!(both, once);
    uploaded(&format!("{path}/replace"), &[], "walls.glb", &glb);
    assert_eq!(data(park), both);
    let (status, out) = upload(&format!("{path}/replace"), &[], "w.glb", b"glTF, or not");
    assert_eq!(status, 400, "{out}");
    let songs = id_of("audio/sequenced_songs.dat");
    song_from_midi(songs);
    // a park that is too large for the game's memory
    let mut large = once.clone();
    large.resize(2_600_000, 0);
    let (status, out) = upload(&format!("/api/entry/{park}/replace"), &[], "f.dat", &large);
    assert_eq!(status, 400, "{out}");
    let why = out["error"].as_str().unwrap();
    assert!(why.contains("unpacked: 2,600,000 bytes"), "{why}");
    // a match sets memory aside by the largest character
    let mut large = data(mario);
    large.resize(400_000, 0);
    let (status, out) = upload(&format!("/api/entry/{mario}/replace"), &[], "f.dat", &large);
    assert_eq!(status, 400, "{out}");
    let why = out["error"].as_str().unwrap();
    assert!(
        why.contains("char/mario/model.dat is too large for a match"),
        "{why}"
    );
    post(&format!("/api/entry/{park}/restore"), &json!({}));

    // a sound effect and a music track
    let group = 30;
    // the list of changes calls sounds and music what their pages call them
    let names = get_json("/api/catalog")["names"].clone();
    let named = |w: &str| names.as_object().unwrap().values().any(|n| n == w);
    assert!(named("Common sounds") && named("Mario Stadium - sounds"));
    assert!(named("Mario Stadium - music"));
    let was = get(&format!("/api/entry/{group}/audio/0.wav"));
    let wav = sound(16000, 0.1);
    uploaded(
        &format!("/api/entry/{group}/audio/0/replace"),
        &[],
        "d.wav",
        &wav,
    );
    assert_ne!(get(&format!("/api/entry/{group}/audio/0.wav")), was);
    let music = get_json("/api/music");
    let track = music["tracks"].as_array().unwrap()[0]["file"]
        .as_str()
        .unwrap()
        .to_string();
    let job = uploaded(
        "/api/music/install",
        &[("track", &track)],
        "e.wav",
        &sound(32000, 1.0),
    );
    let job = format!("/api/job/{}", job["job"].as_str().unwrap());
    let state = loop {
        let j = get_json(&job);
        if j["state"] != "running" {
            break j;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(state["state"], "done", "{state}");
    let named = |m: &BTreeMap<PathBuf, Vec<u8>>| {
        let p = m.keys().find(|p| p.ends_with(&track)).expect("the track");
        m[p].clone()
    };
    assert_ne!(named(&files(&game)), named(&before));

    // what can't be done changes nothing
    let now = files(&game);
    let mut huge = data(copy);
    // noise, so that packing it doesn't make it smaller
    huge.extend((0..3u32 << 20).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8));
    let (status, out) = upload(&format!("/api/entry/{copy}/replace"), &[], "f.dat", &huge);
    assert_eq!(status, 400, "{out}");
    let (status, out) = upload(&format!("{tex}/replace"), &[], "g.png", b"not a picture");
    assert_eq!(status, 400, "{out}");
    same_files(&game, &now, "after refused edits");

    let edited = modified()["edited"].clone();
    for id in [hands, mario, copy, menus, stats, group] {
        assert!(
            edited.as_array().unwrap().contains(&json!(id)),
            "{id} in {edited}"
        );
    }

    // the Undo button, all the way back and forward again
    let all = |ids: &Value| -> BTreeMap<u64, Vec<u8>> {
        let ids = ids.as_array().unwrap().iter().map(|i| i.as_u64().unwrap());
        ids.map(|i| (i, data(i))).collect()
    };
    let made = all(&edited);
    let value = |k: &str| get_json(k)["values"].clone();
    let song = |m: &BTreeMap<PathBuf, Vec<u8>>| named(m);
    let steps = |way: &str| {
        let mut n = 0;
        while !get_json("/api/undo")[way].is_null() {
            post(&format!("/api/{way}"), &json!({}));
            n += 1;
        }
        n
    };
    let numbers = value(&key);
    let n = steps("undo");
    assert!(n > 20, "{n} steps");
    nothing("after pressing Undo");
    same_files(&game, &before, "after pressing Undo");
    assert_eq!(steps("redo"), n);
    assert_eq!(modified()["edited"], edited);
    for (id, was) in &made {
        assert!(data(*id) == *was, "{id} after pressing Redo");
    }
    assert_eq!(value(&key), numbers);
    assert_eq!(song(&files(&game)), song(&now));

    // what another program did since then is not undone
    let last = get_json("/api/undo")["undo"].clone();
    assert_eq!(last["name"], json!(track), "{last}");
    let at = |m: &BTreeMap<PathBuf, Vec<u8>>| {
        let p = m.keys().find(|p| p.ends_with(&track)).expect("the track");
        game.join(p)
    };
    let mine = song(&now);
    fs::write(at(&now), &mine[..mine.len() / 2]).unwrap();
    let (status, out) = send("POST", "/api/undo", "", Vec::new());
    let out = String::from_utf8_lossy(&out).into_owned();
    assert!(status == 400 && out.contains(&track), "{out}");
    assert_eq!(song(&files(&game)).len(), mine.len() / 2);
    fs::write(at(&now), &mine).unwrap();

    // undone in another order than made
    let restore = |id: u64| post(&format!("/api/entry/{id}/restore"), &json!({}));
    restore(mario);
    restore(red_toad);
    post(&key.replace("table?", "table/restore?"), &json!({}));
    restore(hands);
    post(&format!("/api/music/restore?track={track}"), &json!({}));
    restore(group);
    restore(menus);
    restore(stats);
    restore(songs);
    nothing("after the undo");
    same_files(&game, &before, "after the undo");

    // one character in another's place
    let slots = |s: usize, t: usize| format!("/api/characters/clone?source={s}&target={t}");
    post(&slots(2, 30), &json!({}));
    assert_eq!(modified()["clones"].as_array().unwrap().len(), 1);
    post("/api/characters/restore?target=30", &json!({}));
    nothing("after undoing the clone");
    same_files(&game, &before, "after undoing the clone");

    // the same with the buttons, with a changed file of the clone's own
    post(&slots(2, 30), &json!({}));
    // a clone has files of its own, but none is edited yet
    assert_eq!(modified()["edited"], json!([]));
    let own = modified()["ids"].as_array().unwrap().clone();
    let copy = own.iter().filter_map(Value::as_u64).find(|id| {
        let e = get_json(&format!("/api/entry/{id}"));
        e["textures"].as_array().is_some_and(|t| !t.is_empty())
    });
    let copy = copy.expect("a copied file with textures");
    let (w, h, _) = middle(&get(&format!("{}.png", tex_of(copy))));
    replace(copy, w, h, red);
    let changed = data(copy);
    assert_eq!(modified()["edited"], json!([copy]));
    post("/api/characters/restore?target=30", &json!({}));
    nothing("after undoing the second clone");
    post("/api/undo", &json!({}));
    assert_eq!(modified()["clones"].as_array().unwrap().len(), 1);
    assert_eq!(data(copy), changed);
    post("/api/undo", &json!({}));
    assert_ne!(data(copy), changed);
    post("/api/undo", &json!({}));
    nothing("after pressing Undo on the clone");
    same_files(&game, &before, "after pressing Undo on the clone");
    post("/api/redo", &json!({}));
    post("/api/redo", &json!({}));
    assert_eq!(data(copy), changed);
    post("/api/redo", &json!({}));
    nothing("after pressing Redo to the end");

    // extracting the disc again keeps an edited file, whatever its size, and adds a missing one
    let music = game.join("files/snd/my_snd_h");
    let (mine, gone) = (music.join("toy_h.adp"), music.join("result_h.adp"));
    fs::write(&mine, b"mine").unwrap();
    fs::remove_file(&gone).unwrap();
    dump_iso(Some(&game), None, &mut |_| {}, None, Some(&image)).unwrap();
    assert_eq!(fs::read(&mine).unwrap(), b"mine");
    assert!(gone.is_file());
}

/// A song from its own MIDI file, with a loop.
fn song_from_midi(songs: u64) {
    let imported = |n: usize| {
        let song = format!("/api/entry/{songs}/song/{n}");
        let mid = get(&format!("{song}.mid"));
        let plan = uploaded(&format!("{song}/plan"), &[], "a.mid", &mid);
        assert_eq!(plan["notes"], json!([]), "{plan}");
        let mut settings = plan["settings"].clone();
        settings["repeat"] = json!({"at": [4, 8]});
        let settings = settings.to_string();
        let fields = [("settings", &*settings)];
        upload(&format!("{song}/import"), &fields, "a.mid", &mid)
    };
    let (status, out) = imported(3);
    assert_eq!(status, 200, "{out}");
    let song = format!("/api/entry/{songs}/song/3");
    let mid = get(&format!("{song}.mid"));
    let plan = uploaded(&format!("{song}/plan"), &[], "a.mid", &mid);
    assert_eq!(plan["repeat"], json!([4.0, 8.0]));
    assert_eq!(plan["original_repeat"], Value::Null);
    // the game would wait for this one to end
    let (status, out) = imported(8);
    assert_eq!(status, 400, "{out}");
    let (status, out) = upload(&format!("{song}/plan"), &[], "a.mid", b"MThd, or not");
    assert_eq!(status, 400, "{out}");
}
