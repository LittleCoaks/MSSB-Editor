//! Build a synthetic extracted disc, build-disc it to an ISO and a folder, verify.

use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use mssb_core::builddisc::{build_disc, Options};
use mssb_core::cancel::Cancel;
use mssb_core::foldiso;
use mssb_core::fst::{self, Entry, Kind};
use mssb_core::game::{Game, Layout};
use mssb_core::modtoml::Header;

fn tempdir(name: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("mssbtool-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}

fn pattern(seed: u8, len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed))
        .collect()
}

const FILES: [(&str, u8, usize); 4] = [
    ("aaaa.dat", 1, 0x1801),
    ("sub/x.bin", 2, 100),
    ("sub/deep/y.bin", 3, 0x9000),
    ("z.txt", 4, 0),
];

fn make_tiny_dol() -> Vec<u8> {
    let mut d = vec![0u8; 0x100 + 0x40];
    d[0..4].copy_from_slice(&0x100u32.to_be_bytes());
    d[0x48..0x4c].copy_from_slice(&0x8000_3100u32.to_be_bytes());
    d[0x90..0x94].copy_from_slice(&0x40u32.to_be_bytes());
    d[0x100..].copy_from_slice(&pattern(9, 0x40));
    d
}

fn make_apploader() -> Vec<u8> {
    // 0x20-byte header (date, entry, size, trailer) + body + trailer
    let mut a = vec![0u8; 0x20];
    a[..10].copy_from_slice(b"2001/10/28");
    a[0x10..0x14].copy_from_slice(&0x8120_0000u32.to_be_bytes());
    a[0x14..0x18].copy_from_slice(&0x300u32.to_be_bytes());
    a[0x18..0x1c].copy_from_slice(&0x20u32.to_be_bytes());
    a.extend(pattern(5, 0x320));
    a
}

fn make_orig(root: &Path) {
    fs::create_dir_all(root.join("sys")).unwrap();
    let mut boot = vec![0u8; 0x440];
    boot[..6].copy_from_slice(b"GYQE01");
    boot[0x1c..0x20].copy_from_slice(&0xC233_9F3Du32.to_be_bytes());
    boot[0x20..0x2b].copy_from_slice(b"Synthetic\0\0");
    fs::write(root.join("sys/boot.bin"), boot).unwrap();
    fs::write(root.join("sys/bi2.bin"), pattern(7, 0x2000)).unwrap();
    fs::write(root.join("sys/apploader.img"), make_apploader()).unwrap();
    fs::write(root.join("sys/main.dol"), make_tiny_dol()).unwrap();
    let f = |n: &str| Entry {
        name: n.into(),
        kind: Kind::File { offset: 0, size: 0 },
    };
    let d = |n: &str, p, x| Entry {
        name: n.into(),
        kind: Kind::Dir { parent: p, next: x },
    };
    let entries = vec![
        d("", 0, 7),
        f("aaaa.dat"),
        d("sub", 0, 6),
        f("x.bin"),
        d("deep", 2, 6),
        f("y.bin"),
        f("z.txt"),
    ];
    fs::write(root.join("sys/fst.bin"), fst::build(&entries)).unwrap();
    for (p, seed, len) in FILES {
        let path = root.join("files").join(p);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, pattern(seed, len)).unwrap();
    }
    // A decompressed rel that is not a disc file: must not end up on the disc.
    fs::write(root.join("files/game.rel"), b"not a disc file").unwrap();
}

fn read_iso_files(iso: &Path, expect_dol: &[u8]) -> Vec<(String, Vec<u8>)> {
    let disc = nod::Disc::new(iso).expect("nod opens our ISO");
    assert!(disc.header().is_gamecube());
    assert_eq!(disc.header().game_id_str(), "GYQE01");
    let mut part = disc.open_partition_kind(nod::PartitionKind::Data).unwrap();
    let meta = part.meta().unwrap();
    let fst = meta.fst().unwrap();
    let mut out = Vec::new();
    for (_, node, name) in fst.iter() {
        let _ = name;
        if node.is_file() {
            assert_eq!(node.offset(false) % 0x8000, 0);
        }
    }
    let ents = fst::parse(&meta.raw_fst).unwrap();
    for (_, path) in fst::files(&ents).unwrap() {
        let (_, node) = fst
            .find(&path)
            .unwrap_or_else(|| panic!("nod can't find {path}"));
        let mut s = Vec::new();
        part.open_file(node).unwrap().read_to_end(&mut s).unwrap();
        out.push((path, s));
    }
    assert_eq!(&meta.raw_dol[..], expect_dol);
    assert_eq!(&meta.raw_apploader[..], &make_apploader()[..]);
    out
}

#[test]
fn iso_and_folder_output() {
    let tmp = tempdir("iso");
    let orig = tmp.join("orig");
    make_orig(&orig);

    // Replacement files: a new main.dol and a bigger aaaa.dat.
    let new_dol = {
        let mut d = make_tiny_dol();
        d.extend(vec![0xAB; 0x200]);
        d[0x90..0x94].copy_from_slice(&0x240u32.to_be_bytes());
        d
    };
    fs::write(tmp.join("new.dol"), &new_dol).unwrap();
    let new_aaaa = pattern(77, 0x20000);
    fs::write(tmp.join("new_aaaa.dat"), &new_aaaa).unwrap();
    let repl = vec![
        ("sys/main.dol".to_string(), tmp.join("new.dol")),
        ("files/aaaa.dat".to_string(), tmp.join("new_aaaa.dat")),
    ];

    // --- ISO ---
    let iso = tmp.join("out.iso");
    build_disc(&Options {
        added: vec![],
        orig_dir: orig.clone(),
        out: iso.clone(),
        replacements: repl.clone(),
        patches: vec![],
        copy: false,
        header: None,
    })
    .unwrap();
    let got = read_iso_files(&iso, &new_dol);
    assert_eq!(got.len(), 4);
    for (path, bytes) in &got {
        let expect = if path == "aaaa.dat" {
            new_aaaa.clone()
        } else {
            let (_, seed, len) = FILES.iter().find(|(p, _, _)| p == path).unwrap();
            pattern(*seed, *len)
        };
        assert_eq!(bytes, &expect, "{path}");
    }
    assert!(!got.iter().any(|(p, _)| p.ends_with(".rel")));
    // dol replacement visible via boot.bin's dol offset
    let mut f = fs::File::open(&iso).unwrap();
    let mut boot = [0u8; 0x440];
    f.read_exact(&mut boot).unwrap();
    let dol_off = u32::from_be_bytes(boot[0x420..0x424].try_into().unwrap()) as u64;
    let fst_off = u32::from_be_bytes(boot[0x424..0x428].try_into().unwrap()) as u64;
    let fst_size = u32::from_be_bytes(boot[0x428..0x42c].try_into().unwrap()) as u64;
    assert_eq!(
        u32::from_be_bytes(boot[0x42c..0x430].try_into().unwrap()) as u64,
        fst_size
    );
    assert_eq!(dol_off, (0x2440u64 + 0x340).div_ceil(0x100) * 0x100);
    f.seek(SeekFrom::Start(dol_off)).unwrap();
    let mut d = vec![0u8; new_dol.len()];
    f.read_exact(&mut d).unwrap();
    assert_eq!(d, new_dol);
    assert!(fst_off >= dol_off + new_dol.len() as u64);
    // not padded to full disc size
    assert!(fs::metadata(&iso).unwrap().len() < 0x100000);
    // a mod's own ID and title change nothing else
    let named = tmp.join("named.iso");
    build_disc(&Options {
        added: vec![],
        orig_dir: orig.clone(),
        out: named.clone(),
        replacements: repl.clone(),
        patches: vec![],
        copy: false,
        header: Some(Header {
            game_id: "GYQE77".into(),
            title: Some("Mine".into()),
        }),
    })
    .unwrap();
    let mut plain = fs::read(&iso).unwrap();
    plain[..6].copy_from_slice(b"GYQE77");
    plain[0x20..0x60].fill(0);
    plain[0x20..0x24].copy_from_slice(b"Mine");
    assert!(fs::read(&named).unwrap() == plain);
    // apploader intact at 0x2440
    f.seek(SeekFrom::Start(0x2440)).unwrap();
    let mut a = vec![0u8; make_apploader().len()];
    f.read_exact(&mut a).unwrap();
    assert_eq!(a, make_apploader());

    // --- folder (symlinks) ---
    let out = tmp.join("outdir");
    for round in 0..2 {
        // second round: idempotent re-run over previous output
        build_disc(&Options {
            added: vec![],
            orig_dir: orig.clone(),
            out: out.clone(),
            replacements: repl.clone(),
            patches: vec![],
            copy: false,
            header: None,
        })
        .unwrap();
        let _ = round;
        assert_eq!(
            fs::read(out.join("files/sub/deep/y.bin")).unwrap(),
            pattern(3, 0x9000)
        );
        assert_eq!(fs::read(out.join("files/aaaa.dat")).unwrap(), new_aaaa);
        assert_eq!(fs::read(out.join("sys/main.dol")).unwrap(), new_dol);
        assert!(!out.join("files/game.rel").exists());
        let ents = fst::parse(&fs::read(out.join("sys/fst.bin")).unwrap()).unwrap();
        assert_eq!(fst::files(&ents).unwrap().len(), 4);
    }
    #[cfg(unix)]
    {
        assert!(fs::symlink_metadata(out.join("files/sub/x.bin"))
            .unwrap()
            .file_type()
            .is_symlink());
        let target = fs::read_link(out.join("files/sub/x.bin")).unwrap();
        assert!(target.is_absolute());
        assert!(!fs::symlink_metadata(out.join("files/aaaa.dat"))
            .unwrap()
            .file_type()
            .is_symlink());
    }
    // --copy: no symlinks
    let out2 = tmp.join("outcopy");
    build_disc(&Options {
        added: vec![],
        orig_dir: orig.clone(),
        out: out2.clone(),
        replacements: vec![],
        patches: vec![],
        copy: true,
        header: None,
    })
    .unwrap();
    assert!(!fs::symlink_metadata(out2.join("files/sub/x.bin"))
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(
        fs::read(out2.join("sys/main.dol")).unwrap(),
        make_tiny_dol()
    );

    // --- a disc image as the source ---
    // An ISO built from the folder, used as the source, gives the same ISO,
    // and the same output with replacements.
    let base = tmp.join("base.iso");
    build_disc(&Options {
        added: vec![],
        orig_dir: orig.clone(),
        out: base.clone(),
        replacements: vec![],
        patches: vec![],
        copy: false,
        header: None,
    })
    .unwrap();
    let again = tmp.join("again.iso");
    build_disc(&Options {
        added: vec![],
        orig_dir: base.clone(),
        out: again.clone(),
        replacements: vec![],
        patches: vec![],
        copy: false,
        header: None,
    })
    .unwrap();
    assert!(
        fs::read(&base).unwrap() == fs::read(&again).unwrap(),
        "image source changed an unmodified ISO"
    );
    let from_img = tmp.join("from_img.iso");
    build_disc(&Options {
        added: vec![],
        orig_dir: base.clone(),
        out: from_img.clone(),
        replacements: repl.clone(),
        patches: vec![],
        copy: false,
        header: None,
    })
    .unwrap();
    assert!(
        fs::read(&iso).unwrap() == fs::read(&from_img).unwrap(),
        "image source and folder source differ"
    );
    // Folder output from an image: every file written out.
    let out3 = tmp.join("outimg");
    build_disc(&Options {
        added: vec![],
        orig_dir: base.clone(),
        out: out3.clone(),
        replacements: repl.clone(),
        patches: vec![],
        copy: false,
        header: None,
    })
    .unwrap();
    assert_eq!(
        fs::read(out3.join("files/sub/deep/y.bin")).unwrap(),
        pattern(3, 0x9000)
    );
    assert_eq!(fs::read(out3.join("files/aaaa.dat")).unwrap(), new_aaaa);
    assert_eq!(fs::read(out3.join("sys/main.dol")).unwrap(), new_dol);
    assert_eq!(
        fs::read(out3.join("sys/apploader.img")).unwrap(),
        make_apploader()
    );

    // --- errors ---
    let bad = |disc: &str| {
        build_disc(&Options {
            added: vec![],
            orig_dir: orig.clone(),
            out: tmp.join("bad.iso"),
            replacements: vec![(disc.into(), tmp.join("new.dol"))],
            patches: vec![],
            copy: false,
            header: None,
        })
    };
    assert!(bad("files/nope.bin").is_err());
    assert!(bad("files/game.rel").is_err()); // exists on host but not on the disc
    assert!(bad("sys/fst.bin").is_err());
    // refuses to wipe the original
    assert!(build_disc(&Options {
        added: vec![],
        orig_dir: orig.clone(),
        out: orig.clone(),
        replacements: vec![],
        patches: vec![],
        header: None,
        copy: false
    })
    .is_err());
    assert!(orig.join("sys/boot.bin").exists());
    fs::remove_dir_all(&tmp).unwrap();
}

/// A patch file as `assets pack` writes it.
fn patch_file(patches: &[(u64, Vec<u8>)]) -> Vec<u8> {
    let mut b = b"MSSBPAT1".to_vec();
    b.extend((patches.len() as u32).to_be_bytes());
    for (off, data) in patches {
        b.extend(off.to_be_bytes());
        b.extend((data.len() as u64).to_be_bytes());
        b.extend(data);
    }
    b
}

#[test]
fn patched_file() {
    let tmp = tempdir("patch");
    let orig = tmp.join("orig");
    make_orig(&orig);
    // y.bin is 0x9000 bytes: overwrite a range inside it, and add one past its
    // end with a gap of zeros before it.
    let inside = (0x100u64, vec![0xEEu8; 0x40]);
    let after = (0x9800u64, vec![0x55u8; 0x123]);
    fs::write(
        tmp.join("y.patch"),
        patch_file(&[inside.clone(), after.clone()]),
    )
    .unwrap();
    let iso = tmp.join("out.iso");
    let patches = vec![("files/sub/deep/y.bin".to_string(), tmp.join("y.patch"))];
    build_disc(&Options {
        added: vec![],
        orig_dir: orig.clone(),
        out: iso.clone(),
        replacements: vec![],
        patches,
        copy: false,
        header: None,
    })
    .unwrap();

    let mut expect = pattern(3, 0x9000);
    expect[0x100..0x140].copy_from_slice(&inside.1);
    expect.resize(0x9800, 0);
    expect.extend(&after.1);
    let got = read_iso_files(&iso, &make_tiny_dol());
    let (_, y) = got.iter().find(|(p, _)| p == "sub/deep/y.bin").unwrap();
    assert_eq!(y, &expect);
    let (_, x) = got.iter().find(|(p, _)| p == "sub/x.bin").unwrap();
    assert_eq!(x, &pattern(2, 100));

    // An empty patch leaves the file as it was.
    fs::write(tmp.join("empty.patch"), patch_file(&[])).unwrap();
    let patches = vec![("files/sub/deep/y.bin".to_string(), tmp.join("empty.patch"))];
    build_disc(&Options {
        added: vec![],
        orig_dir: orig.clone(),
        out: iso.clone(),
        replacements: vec![],
        patches,
        copy: false,
        header: None,
    })
    .unwrap();
    let got = read_iso_files(&iso, &make_tiny_dol());
    let (_, y) = got.iter().find(|(p, _)| p == "sub/deep/y.bin").unwrap();
    assert_eq!(y, &pattern(3, 0x9000));
    let _ = fs::remove_dir_all(&tmp);
}

/// An extracted game at `root`, with the image `iso` as its original.
fn folder_game(root: &Path, iso: Option<&Path>) -> Game {
    Game {
        setting: Some(root.to_path_buf()),
        layout: Layout::Dolphin,
        iso: iso.map(Path::to_path_buf),
        files_dir: Some(root.join("files")),
        sys_dir: Some(root.join("sys")),
        problem: String::new(),
        version: None,
        release: &mssb_core::decomp::RELEASES[0],
    }
}

#[test]
fn an_edited_folder_becomes_an_iso() {
    let tmp = tempdir("folder-iso");
    let orig = tmp.join("orig");
    make_orig(&orig);
    let image = tmp.join("original.iso");
    let vanilla = folder_game(&orig, None);
    foldiso::write(&vanilla, &image, &mut |_, _| {}).unwrap();
    let untouched = fs::read(&image).unwrap();

    // a whole folder with a longer file, and a music file the disc doesn't have
    let whole = tmp.join("whole");
    make_orig(&whole);
    fs::write(whole.join("files/sub/x.bin"), pattern(40, 0x9001)).unwrap();
    let game = folder_game(&whole, Some(&image));
    assert_eq!(foldiso::whole(&game), Some(whole.clone()));
    let out = tmp.join("whole.iso");
    let mut last = (0, 1);
    let size = foldiso::write(&game, &out, &mut |done, all| last = (done, all)).unwrap();
    assert_eq!(last, (size, size));
    let got = read_iso_files(&out, &make_tiny_dol());
    let file = |got: &[(String, Vec<u8>)], p: &str| {
        let f = got.iter().find(|(n, _)| n == p);
        f.unwrap_or_else(|| panic!("no {p}")).1.clone()
    };
    assert_eq!(got.len(), FILES.len());
    assert_eq!(file(&got, "sub/x.bin"), pattern(40, 0x9001));
    assert_eq!(file(&got, "sub/deep/y.bin"), pattern(3, 0x9000));

    // part of a folder: the rest comes from the image
    let part = tmp.join("part");
    fs::create_dir_all(part.join("files/sub")).unwrap();
    fs::write(part.join("files/sub/x.bin"), pattern(41, 7)).unwrap();
    let game = folder_game(&part, Some(&image));
    assert_eq!(foldiso::whole(&game), None);
    foldiso::write(&game, &out, &mut |_, _| {}).unwrap();
    let got = read_iso_files(&out, &make_tiny_dol());
    assert_eq!(file(&got, "sub/x.bin"), pattern(41, 7));
    assert_eq!(file(&got, "aaaa.dat"), pattern(1, 0x1801));

    // places it doesn't write to, and a folder with nothing to take the rest from
    let kept = fs::read(&out).unwrap();
    let to = |g: &Game, p: &Path| foldiso::write(g, p, &mut |_, _| {}).is_err();
    assert!(to(&game, &image), "over the original");
    assert!(to(&game, &part.join("in.iso")), "in the folder");
    assert!(to(&game, &tmp.join("no/such/folder.iso")));
    assert!(to(&game, &tmp.join("a.rvz")));
    assert!(to(&folder_game(&part, None), &out));

    // stopped part of the way: the ISO that was there stays
    let stop = std::sync::Arc::new(Cancel::default());
    let (g, o) = (game.clone(), out.clone());
    std::thread::spawn(move || {
        stop.attach();
        assert!(foldiso::write(&g, &o, &mut |_, _| stop.stop()).is_err());
    })
    .join()
    .unwrap();
    assert!(fs::read(&out).unwrap() == kept);
    assert!(fs::read(&image).unwrap() == untouched);
    let isos = fs::read_dir(&tmp).unwrap().flatten().count();
    assert_eq!(isos, 5, "nothing half written is left");
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn custom_music_goes_on_the_disc() {
    let tmp = tempdir("custom-music");
    let root = tmp.join("game");
    make_orig(&root);
    // the disc's "sub/deep" folder is its music folder here
    let fst_bin = root.join("sys/fst.bin");
    let mut entries = fst::parse(&fs::read(&fst_bin).unwrap()).unwrap();
    entries[2].name = "snd".into();
    entries[4].name = "my_snd_h".into();
    fs::write(&fst_bin, fst::build(&entries)).unwrap();
    fs::rename(root.join("files/sub"), root.join("files/snd")).unwrap();
    let music = root.join("files/snd/my_snd_h");
    fs::rename(root.join("files/snd/deep"), &music).unwrap();
    fs::write(music.join("custom_02_h.adp"), pattern(50, 64)).unwrap();
    let out = tmp.join("out.iso");
    foldiso::write(&folder_game(&root, None), &out, &mut |_, _| {}).unwrap();
    let got = read_iso_files(&out, &make_tiny_dol());
    let want = [
        ("aaaa.dat", pattern(1, 0x1801)),
        ("snd/x.bin", pattern(2, 100)),
        ("snd/my_snd_h/y.bin", pattern(3, 0x9000)),
        ("snd/my_snd_h/custom_02_h.adp", pattern(50, 64)),
        ("z.txt", Vec::new()),
    ];
    let want: Vec<_> = want.map(|(p, b)| (p.to_string(), b)).into();
    assert!(got == want);
    let _ = fs::remove_dir_all(&tmp);
}
