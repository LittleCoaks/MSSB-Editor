//! The sample mod in samples/added-logo, and packing added files against the real disc.
//! The second needs a decomp folder with the American disc extracted into it:
//! `MSSB_DECOMP=<folder> cargo test --release -p mssb-core --test added`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use mssb_core::added::{self, Added, Source};
use mssb_core::game::Game;
use mssb_core::store::Store;
use mssb_core::{assets, lzss};

fn sample() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/added-logo")
}

fn word(b: &[u8], n: usize) -> u32 {
    u32::from_be_bytes(b[n * 4..n * 4 + 4].try_into().unwrap())
}

#[test]
fn the_sample_is_what_its_picture_shows() {
    let list = added::load(&sample(), "GYQE01").unwrap().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].macro_name(), "ADDED_ASSET_TEX_MY_LOGO");
    let Source::File { path, .. } = &list[0].source else {
        panic!("not a file")
    };
    let data = fs::read(path).unwrap();
    // one RGB5A3 texture: 256 by 128, its pixels after a 32-byte record
    let (w, h) = (256, 128);
    let half = |at: usize| u16::from_be_bytes([data[at], data[at + 1]]);
    assert_eq!((half(0), word(&data, 1)), (1, 0x20));
    assert_eq!(
        (half(12) as usize, half(14) as usize, data[0x1B]),
        (h, w, 5)
    );
    assert_eq!(data.len(), 0x20 + w * h * 2);
    let png = fs::File::open(path.with_extension("png")).unwrap();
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
    let logo = sample().join("added/tex/my_logo.dat");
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
        add("copy/aram", Source::Copy(in_aram.path.clone())),
        add("copy/packed", Source::Copy(packed.path.clone())),
        add("copy/stored", Source::Copy(stored.path.clone())),
        add("tex/logo", file(&logo, true)),
        add("tex/logo_stored", file(&logo, false)),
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
    let logo = fs::read(logo).unwrap();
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
    assert!(check(Source::Copy("no/such.dat".into())).is_err());
    assert!(check(file(&out.join("gone.dat"), true)).is_err());
    fs::remove_dir_all(&out).unwrap();
}

/// Adds, copies, replaces, renames and removes files through the open game, as the pages do.
/// It leaves the folder as it was.
#[test]
fn added_files_are_entries_like_the_games_own() {
    let Some(root) = std::env::var_os("MSSB_DECOMP").map(PathBuf::from) else {
        eprintln!("skipped: set MSSB_DECOMP to a decomp folder with the disc extracted");
        return;
    };
    let had_folder = root.join(added::FOLDER).is_dir();
    let mut st = Store::open(None, None, Some(Game::open_project(&root, None))).unwrap();
    let before = st.entries.len();
    let logo = fs::read(sample().join("added/tex/my_logo.dat")).unwrap();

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
