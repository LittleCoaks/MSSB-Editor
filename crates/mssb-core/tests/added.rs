//! The sample mod in samples/added-logo, and packing added files against the real disc.
//! The second needs a decomp folder with the American disc extracted into it:
//! `MSSB_DECOMP=<folder> cargo test --release -p mssb-core --test added`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use mssb_core::added::{self, Added, Source};
use mssb_core::game::Game;
use mssb_core::store::Store;
use mssb_core::{assets, lzss};

/// Held by each test that changes the decomp folder, so that they take turns.
static FOLDER: Mutex<()> = Mutex::new(());

fn sample() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/added-logo")
}

/// The sample's picture in the game's format.
fn logo() -> Vec<u8> {
    let list = added::load(&sample(), "GYQE01").unwrap().unwrap();
    list[0].source.contents(|_| unreachable!()).unwrap()
}

fn copy(path: &str) -> Source {
    Source::Copy {
        path: path.into(),
        pictures: Vec::new(),
    }
}

fn word(b: &[u8], n: usize) -> u32 {
    u32::from_be_bytes(b[n * 4..n * 4 + 4].try_into().unwrap())
}

#[test]
fn the_sample_is_what_its_picture_shows() {
    let list = added::load(&sample(), "GYQE01").unwrap().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].macro_name(), "ADDED_ASSET_TEX_MY_LOGO");
    let Source::Pictures { files, .. } = &list[0].source else {
        panic!("not made of pictures")
    };
    let data = logo();
    // one RGB5A3 texture: 256 by 128, its pixels after a 32-byte record
    let (w, h) = (256, 128);
    let half = |at: usize| u16::from_be_bytes([data[at], data[at + 1]]);
    assert_eq!((half(0), word(&data, 1)), (1, 0x20));
    assert_eq!(
        (half(12) as usize, half(14) as usize, data[0x1B]),
        (h, w, 5)
    );
    assert_eq!(data.len(), 0x20 + w * h * 2);
    let png = fs::File::open(&files[0]).unwrap();
    let mut png = png::Decoder::new(std::io::BufReader::new(png))
        .read_info()
        .unwrap();
    let mut rgb = vec![0; png.output_buffer_size().unwrap()];
    let info = png.next_frame(&mut rgb).unwrap();
    assert_eq!((info.width, info.height), (w as u32, h as u32));
    assert_eq!(info.color_type, png::ColorType::Rgb);
    for (i, p) in rgb.chunks(3).enumerate() {
        let (x, y) = (i % w, i / w);
        let tile = y / 4 * (w / 4) + x / 4;
        let v = half(0x20 + (tile * 16 + y % 4 * 4 + x % 4) * 2);
        let want = [v >> 10 & 31, v >> 5 & 31, v & 31];
        assert!(
            v & 0x8000 != 0 && [0, 1, 2].map(|c| p[c] as u16 >> 3) == want,
            "{x},{y}"
        );
    }
}

#[test]
fn added_files_go_after_the_games_own() {
    let Some(root) = std::env::var_os("MSSB_DECOMP").map(PathBuf::from) else {
        eprintln!("skipped: set MSSB_DECOMP to a decomp folder with the disc extracted");
        return;
    };
    let orig = root.join("orig/GYQE01");
    let disc = fs::read_to_string(orig.join("disc_path.txt")).unwrap();
    let disc = PathBuf::from(disc.trim());
    let (manifest, hashes) = (
        root.join("config/GYQE01/assets.txt"),
        orig.join("assets.sha1"),
    );
    let m = assets::load_manifest(&manifest).unwrap();
    let by = |f: &dyn Fn(&assets::Asset) -> bool| m.assets.iter().find(|a| f(a)).unwrap();
    let packed = by(&|a| a.compressed() && !a.rel && a.size() < 1 << 20);
    let stored = by(&|a| !a.compressed());
    let in_aram = by(&|a| a.rel);

    let out = std::env::temp_dir().join(format!("mssb-added-pack-{}", std::process::id()));
    fs::create_dir_all(&out).unwrap();
    let logo_dat = out.join("logo.dat");
    fs::write(&logo_dat, logo()).unwrap();
    let add = |name: &str, source: Source| Added {
        name: name.into(),
        toml: PathBuf::new(),
        source,
    };
    let file = |path: &Path, compress| Source::File {
        path: path.to_path_buf(),
        compress,
    };
    let list = [
        add("copy/aram", copy(&in_aram.path)),
        add("copy/packed", copy(&packed.path)),
        add("copy/stored", copy(&stored.path)),
        add("tex/logo", file(&logo_dat, true)),
        add("tex/logo_stored", file(&logo_dat, false)),
    ];
    assets::check_added(&manifest, &hashes, &list).unwrap();
    let assets_dir = root.join("assets");
    let pack = |files: &[Added]| {
        assets::pack_with(&disc, &manifest, &assets_dir, &hashes, &out, files).unwrap();
        let patch = assets::read_patch(&out.join("zzzz.patch")).unwrap();
        let records = fs::read_to_string(out.join("records.txt")).unwrap();
        (patch, records, added::read_records(&out).unwrap())
    };
    let (before, changes, none) = pack(&[]);
    assert!(none.is_empty());
    let (patch, records, recs) = pack(&list);
    // what the folder changes in the game's own files is the same with and without them
    assert_eq!(records, changes);
    assert!(patch[..before.len()] == before[..]);
    assert_eq!(patch.len(), before.len() + list.len());

    let mut arc = assets::ArchiveReader::open(&disc).unwrap();
    let ends = before.iter().map(|(at, d)| at + d.len() as u64);
    let end = ends.max().unwrap_or(0).max(arc.len);
    let patch: BTreeMap<u64, Vec<u8>> = patch.into_iter().collect();
    let read = |name: &str| {
        let r = &recs[name];
        let (at, len) = (word(r, 2) as u64, word(r, 3) as usize);
        assert!(at >= end && at % 0x800 == 0, "{name} at {at:#x}");
        let raw = &patch[&at][..len];
        let size = (word(r, 1) & 0x0FFF_FFFF) as usize;
        if word(r, 1) >> 28 == 4 {
            lzss::decompress(raw, word(r, 0) & 0xFF, word(r, 0) >> 8, size).unwrap()
        } else {
            raw[..size].to_vec()
        }
    };
    let logo = logo();
    assert!(read("tex/logo") == logo && read("tex/logo_stored") == logo);
    for (name, a) in [
        ("copy/aram", in_aram),
        ("copy/packed", packed),
        ("copy/stored", stored),
    ] {
        let raw = arc.read(a.offset, a.disc_size).unwrap();
        let want = if a.compressed() {
            lzss::decompress(&raw, a.lookback, a.repeat, a.size()).unwrap()
        } else {
            raw[..a.size()].to_vec()
        };
        assert!(read(name) == want, "{name}");
    }

    // the game's own data has to be a copy, and a copy has to be of a file there is
    let own = out.join("own.dat");
    let raw = arc.read(packed.offset, packed.disc_size).unwrap();
    let data = lzss::decompress(&raw, packed.lookback, packed.repeat, packed.size());
    fs::write(&own, data.unwrap()).unwrap();
    let check = |s: Source| assets::check_added(&manifest, &hashes, &[add("x", s)]);
    let e = check(file(&own, true)).unwrap_err().to_string();
    assert!(e.contains("copy = "), "{e}");
    assert!(check(copy("no/such.dat")).is_err());
    assert!(check(file(&out.join("gone.dat"), true)).is_err());
    fs::remove_dir_all(&out).unwrap();
}

/// What Build packs for the added file `name`, which has to be `want`: the files the pages show and
/// the ones the game gets are made in two places.
fn pack_one(root: &Path, name: &str, want: &[u8]) -> Vec<u8> {
    let orig = root.join("orig/GYQE01");
    let disc = fs::read_to_string(orig.join("disc_path.txt")).unwrap();
    let list = added::load(root, "GYQE01").unwrap().unwrap();
    let list: Vec<_> = list.into_iter().filter(|a| a.name == name).collect();
    let out = std::env::temp_dir().join(format!(
        "mssb-added-one-{}-{}",
        std::process::id(),
        name.replace('/', "-")
    ));
    assets::pack_with(
        Path::new(disc.trim()),
        &root.join("config/GYQE01/assets.txt"),
        &root.join("assets"),
        &orig.join("assets.sha1"),
        &out,
        &list,
    )
    .unwrap();
    let r = added::read_records(&out).unwrap()[name];
    let patch = assets::read_patch(&out.join("zzzz.patch")).unwrap();
    let raw = &patch.iter().find(|p| p.0 == word(&r, 2) as u64).unwrap().1;
    fs::remove_dir_all(&out).unwrap();
    assert_eq!(word(&r, 1) >> 28, 4);
    let raw = &raw[..word(&r, 3) as usize];
    lzss::decompress(raw, word(&r, 0) & 0xFF, word(&r, 0) >> 8, want.len()).unwrap()
}

/// A file the folder's own build makes: its entry before and after, and that Build packs what
/// is in it now. It leaves the folder as it was.
#[test]
fn a_file_the_build_makes_is_packed_as_it_is_now() {
    let Some(root) = std::env::var_os("MSSB_DECOMP").map(PathBuf::from) else {
        eprintln!("skipped: set MSSB_DECOMP to a decomp folder with the disc extracted");
        return;
    };
    let _turn = FOLDER.lock();
    let toml = root.join("added/zz_built/park.toml");
    let made = root.join("build/GYQE01/zz_built/font.dat");
    fs::create_dir_all(toml.parent().unwrap()).unwrap();
    fs::write(&toml, "built = \"zz_built/font.dat\"\n").unwrap();
    let mut st = Store::open(None, None, Some(Game::open_project(&root, None))).unwrap();
    let entry = |st: &Store| {
        let e = st.entries.iter().find(|e| e.name == "zz_built/park");
        e.unwrap().clone()
    };
    let e = entry(&st);
    assert!(st.added_problems.is_empty(), "{:?}", st.added_problems);
    assert_eq!((e.tag.as_str(), e.size, e.ntex), ("added:built", 0, 0));
    assert!(st.data(&e).unwrap().is_empty());
    st.info(&e).unwrap();

    fs::create_dir_all(made.parent().unwrap()).unwrap();
    let mut data = logo();
    for fill in [0x11, 0x99] {
        data[0x20..].fill(fill);
        fs::write(&made, &data).unwrap();
        st.refresh_added();
        let e = entry(&st);
        assert_eq!((e.size, e.ntex), (data.len() as u64, 1));
        assert!(*st.data(&e).unwrap() == data);
        assert!(st.replace_added(e.id, &data).is_err());
        assert!(pack_one(&root, "zz_built/park", &data) == data);
    }
    fs::remove_dir_all(made.parent().unwrap()).unwrap();
    st.remove_added(entry(&st).id).unwrap();
    assert!(!root.join("added/zz_built").exists());
}

/// Adds, copies, replaces, renames and removes files through the open game, as the pages do.
/// It leaves the folder as it was.
#[test]
fn added_files_are_entries_like_the_games_own() {
    let Some(root) = std::env::var_os("MSSB_DECOMP").map(PathBuf::from) else {
        eprintln!("skipped: set MSSB_DECOMP to a decomp folder with the disc extracted");
        return;
    };
    let _turn = FOLDER.lock();
    let had_folder = root.join(added::FOLDER).is_dir();
    let mut st = Store::open(None, None, Some(Game::open_project(&root, None))).unwrap();
    let before = st.entries.len();
    let logo = logo();

    let id = st.add_file("zz_test/logo", &logo).unwrap();
    let e = st.get(&id.to_string()).unwrap();
    assert_eq!((e.archive.as_str(), e.ntex), ("added", 1));
    assert_eq!(st.paths[&id], "added/zz_test/logo");
    assert!(*st.data(e).unwrap() == logo);
    let png = st.thumb_png(e, true).unwrap().unwrap();

    // another picture, and the small one made of it is new too
    let mut dark = logo.clone();
    dark[0x20..].fill(0x80);
    st.replace_added(id, &dark).unwrap();
    let e = st.get(&id.to_string()).unwrap();
    assert!(*st.data(e).unwrap() == dark);
    assert!(st.thumb_png(e, true).unwrap().unwrap() != png);

    let park = st.game_file("stadium/mario_stadium.dat").unwrap().clone();
    let own = st.original(&park).unwrap();
    let own = own.unwrap_or_else(|| st.data(&park).unwrap().to_vec());
    assert!(st.add_file("zz_test/own", &own).is_err());
    let copy = st.add_copy("zz_test/park", park.id).unwrap();
    assert!(*st.data(st.get(&copy.to_string()).unwrap()).unwrap() == own);
    assert!(st.replace_added(copy, &logo).is_err());

    // a picture of the copy's own, and the game's again
    let sign = mssb_core::gx::to_png(8, 8, &[255, 0, 0, 255].repeat(64)).unwrap();
    let content = |st: &Store, id: u64| st.data(st.get(&id.to_string()).unwrap()).unwrap();
    st.set_added_picture(copy, 5, Some(&sign)).unwrap();
    let changed = content(&st, copy);
    let red = |data: &[u8]| {
        let fi = mssb_core::formats::identify(data).unwrap();
        let t = fi.all_textures()[5].1;
        (
            t.width,
            t.decode_rgba(data).unwrap()[..4] == [255, 0, 0, 255],
        )
    };
    assert_eq!(red(&changed), (8, true));
    let packed = pack_one(&root, "zz_test/park", &changed);
    assert!(packed == *changed);
    st.set_added_picture(copy, 5, None).unwrap();
    assert!(*content(&st, copy) == own);

    // sounds
    let mono = |n: usize| {
        let pcm = (0..n).map(|i| (i % 64) as i16 * 200).collect();
        let (rate, repeat) = (16000, None);
        let m = mssb_core::soundgroup::Mono { pcm, rate, repeat };
        m.wav().unwrap()
    };
    let sfx = st.add_sounds("zz_test/sfx", &mono(4000)).unwrap();
    st.edit_added_sounds(sfx, added::SoundEdit::Add("bell", &mono(800)))
        .unwrap();
    let e = st.get(&sfx.to_string()).unwrap();
    assert_eq!((e.kind.as_str(), e.naud), ("musyx", 2));
    let (mine, theirs) = (st.info(e).unwrap(), st.audio_memory_left().unwrap().0);
    assert!((100_000..0x80_0000).contains(&theirs), "{theirs}");
    // no group of the game's has one of the numbers
    let new = mine.musyx.as_ref().unwrap();
    for g in st.zzzz_entries().into_iter().filter(|e| e.kind == "musyx") {
        let g = st.info(g).unwrap();
        let g = g.musyx.as_ref().unwrap();
        assert!(g.id < new.id && g.samples.iter().all(|s| s.id < new.samples[0].id));
        assert!(g.sfx.iter().all(|s| s.id < new.sfx[0].id));
        assert!(g.macros.keys().all(|m| *m < new.sfx[0].macro_id));
    }
    assert!(st.replace_added(sfx, b"RIFF").is_err());
    st.remove_added(sfx).unwrap();

    // a song
    let adp = mssb_core::music::dtkadpcm::encode(&[900; 60_000], &[-900; 60_000]);
    let song = st.add_stream("zz_test/song", &adp).unwrap();
    let e = st.get(&song.to_string()).unwrap();
    assert_eq!((e.kind.as_str(), e.naud), ("dtk-adpcm", 1));
    assert_eq!(st.info(e).unwrap().audio.len(), 1);
    assert!(st.replace_added(song, b"RIFF").is_err());
    st.replace_added(song, &adp).unwrap();
    let theirs = fs::read(root.join("assets/snd/my_snd_h/home_in_h.adp")).unwrap();
    assert!(st.add_stream("zz_test/theirs", &theirs).is_err());
    st.remove_added(song).unwrap();

    // a file made of a PNG
    let cmpr = added::format_by_name("CMPR").unwrap();
    let made = st.add_picture("zz_test/sign", &sign, cmpr).unwrap();
    assert_eq!(st.get(&made.to_string()).unwrap().ntex, 1);
    let was = content(&st, made);
    let blue = mssb_core::gx::to_png(8, 8, &[0, 0, 255, 255].repeat(64)).unwrap();
    st.set_added_picture(made, 0, Some(&blue)).unwrap();
    assert!(content(&st, made) != was);
    assert!(st.set_added_picture(made, 0, None).is_err());
    assert!(st.replace_added(made, &logo).is_err());
    st.remove_added(made).unwrap();
    assert!(st.add_copy("zz_test/again", id).is_err());
    let again = st.add_copy("zz_test/again", copy).unwrap();

    let new = st.rename_added(id, "zz_test/other").unwrap();
    assert!(new != id && st.by_id(id).is_none());
    assert!(*st.data(st.get(&new.to_string()).unwrap()).unwrap() == dark);
    // what the game has was never touched
    assert!(st.modified_ids().unwrap().iter().all(|i| *i < 1_000_000));

    // a description that can't be used is reported, and the game still opens
    let broken = root.join("added/zz_test/broken.toml");
    fs::write(&broken, "file = \"gone.dat\"").unwrap();
    st.refresh_added();
    assert_eq!(st.added_problems.len(), 1, "{:?}", st.added_problems);
    assert!(st.added_problems[0].starts_with("added/zz_test/broken.toml"));
    assert!(st.by_id(new).is_some());
    fs::remove_file(&broken).unwrap();

    for i in [new, copy, again] {
        st.remove_added(i).unwrap();
    }
    assert_eq!(st.entries.len(), before);
    assert!(!root.join("added/zz_test").exists());
    if !had_folder {
        fs::remove_dir(root.join(added::FOLDER)).unwrap();
        mssb_core::decomp::write_header(&root, st.game.release).unwrap();
    }
}
