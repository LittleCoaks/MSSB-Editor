//! A sample of what the editor exports and plays, hashed: models as glTF and COLLADA, songs,
//! movies, text and collision. `tests/reference/samples_GYQE01.json` holds the hashes of
//! output that was checked by eye and ear.
//!
//! Skips unless `MSSB_GAME` names the retail US disc (an image or a folder). Run it in release:
//! `MSSB_GAME=... cargo test --release -p mssb-core --test samples`. After a change that is
//! meant to change the output, look at it first: `MSSB_SAMPLES_OUT=<folder>` writes every
//! sample there. `MSSB_SAMPLES_UPDATE=1` then records the new hashes.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use mssb_core::game::Game;
use mssb_core::hvqm4::Hvqm4;
use mssb_core::index::Entry;
use mssb_core::store::models::ModelOpts;
use mssb_core::store::Store;
use sha1::{Digest, Sha1};

fn hex(h: Sha1) -> String {
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

struct Samples {
    st: Store,
    out: Option<PathBuf>,
    got: BTreeMap<String, String>,
}

impl Samples {
    fn entry(&self, path: &str) -> Entry {
        let id = self.st.paths.iter().find(|(_, p)| *p == path);
        let id = id.unwrap_or_else(|| panic!("no {path}")).0;
        self.st.by_id(*id).unwrap().clone()
    }

    fn write(&self, name: &str, data: &[u8]) {
        if let Some(dir) = &self.out {
            fs::create_dir_all(dir).unwrap();
            fs::write(dir.join(name), data).unwrap();
        }
    }

    fn add(&mut self, name: &str, data: &[u8]) {
        assert!(!data.is_empty(), "{name} is empty");
        self.write(name, data);
        self.got
            .insert(name.to_string(), hex(Sha1::new_with_prefix(data)));
    }

    /// A model as glTF, and as COLLADA with its pictures.
    fn model(&mut self, name: &str, path: &str, section: usize, opts: &ModelOpts) {
        let e = self.entry(path);
        let glb = self.st.glb(&e, section, opts).unwrap();
        self.add(&format!("{name}.glb"), &glb);
        let (dae, pngs) = self.st.collada(&e, section, name, opts).unwrap();
        self.add(&format!("{name}.dae"), dae.as_bytes());
        let mut all = Sha1::new();
        for (n, png) in pngs.iter() {
            all.update(n.to_le_bytes());
            all.update(png);
        }
        self.got.insert(format!("{name} pictures"), hex(all));
        if let Some(dir) = &self.out {
            self.st.write_collada(&e, section, dir, name, opts).unwrap();
        }
    }

    /// Every picture and all the sound of a movie. The folder gets three of the pictures.
    fn movie(&mut self, path: &str) {
        let name = path.rsplit('/').next().unwrap().trim_end_matches(".dat");
        let data = self.st.data(&self.entry(path)).unwrap();
        let movie = Hvqm4::open(&data).unwrap();
        let (w, h) = (movie.header().width, movie.header().height);
        let (mut all, mut n) = (Sha1::new(), 0u32);
        movie
            .decode_rgb(|index, rgb| {
                all.update(index.to_le_bytes());
                all.update(rgb);
                if n.is_multiple_of(200) {
                    let mut ppm = format!("P6 {w} {h} 255\n").into_bytes();
                    ppm.extend_from_slice(rgb);
                    self.write(&format!("{name}_{index}.ppm"), &ppm);
                }
                n += 1;
            })
            .unwrap();
        self.got.insert(format!("{name} {n} pictures"), hex(all));
        let audio = movie.decode_audio().unwrap();
        let pcm: Vec<u8> = audio.samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        self.add(
            &format!("{name}_{}hz_{}ch.pcm", audio.sample_rate, audio.channels),
            &pcm,
        );
    }
}

#[test]
fn exports_match_the_reference() {
    let Ok(game) = std::env::var("MSSB_GAME") else {
        eprintln!("MSSB_GAME not set, skipping");
        return;
    };
    let game = Game::detect(Some(Path::new(&game)), None);
    let mut s = Samples {
        st: Store::open(None, None, Some(game)).expect("store"),
        out: std::env::var_os("MSSB_SAMPLES_OUT").map(PathBuf::from),
        got: BTreeMap::new(),
    };

    // a character: still, with a rig, animations and hands, and in another colour
    let mario = "char/mario/model.dat";
    let still = ModelOpts::default();
    s.model("mario_still", mario, 2, &still);
    let banks = s.st.banks(&s.entry(mario)).unwrap();
    let batting = s.entry("char/mario/anim_batting.dat").id;
    let bank = banks.iter().find(|b| b.entry == batting).expect("bank");
    let moving = ModelOpts {
        rig: true,
        bank_keys: vec![bank.key.clone()],
        parts: "L_hand,R_hand".into(),
        ..Default::default()
    };
    s.model("mario_batting", mario, 2, &moving);
    let toad = s.entry("char/toad_red/model.dat");
    let models = s.st.models(&toad).unwrap();
    let colour = s.st.variants(&toad).unwrap()[1].slot;
    let blue = ModelOpts {
        variant: Some(colour),
        ..Default::default()
    };
    s.model(
        "toad_variant",
        "char/toad_red/model.dat",
        models[0].section,
        &blue,
    );
    let cup = "prop/mushroom_cup.dat";
    s.model("mushroom_cup", cup, 1, &still);

    // a whole stadium, and what the ball bounces on
    let stadium = s.entry("stadium/mario_stadium.dat");
    let glb = s.st.scene_glb(&stadium).unwrap();
    s.add("mario_stadium.glb", &glb);
    let (dae, _) = s.st.scene_collada(&stadium, "mario_stadium").unwrap();
    if let Some(dir) = &s.out {
        let zip = s.st.scene_collada_zip(&stadium, "mario_stadium").unwrap();
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join("mario_stadium.zip"), zip).unwrap();
    }
    s.add("mario_stadium.dae", dae.as_bytes());
    // its emblem, base rings and trim are pictures seen through masks
    s.model("yoshi_field", "stadium/yoshi_park.dat", 3, &still);
    let mesh = s.st.collision_mesh(&stadium).unwrap();
    let mesh = serde_json::to_vec(&mesh).unwrap();
    s.add("mario_stadium_collision.json", &mesh);

    // music and sounds
    let songs = s.entry("audio/sequenced_songs.dat");
    for n in 0..2 {
        let midi = s.st.midi(&songs, n).unwrap();
        s.add(&format!("song_{n}.mid"), &midi);
        let wav = s.st.song_wav(&songs, n).unwrap();
        s.add(&format!("song_{n}.wav"), &wav);
    }
    let bank = s.st.instrument_bank().unwrap();
    assert!(bank.is_some(), "no instruments");
    let group = s.st.entries.iter().find(|e| e.id == 30).unwrap().clone();
    let sf2 = s.st.soundfont(&group).unwrap();
    s.add("group_30.sf2", &sf2);

    for movie in ["movie/movie2.dat", "movie/movie3.dat"] {
        s.movie(movie);
    }

    // text in the game's font, and the names Dolphin gives the textures
    let menus = s.entry("text/menus.dat");
    for n in [8, 100, 400] {
        let png = s.st.text_png(&menus, n, 0, 0xFFFF_FFFF).unwrap();
        s.add(&format!("text_{n}.png"), &png);
    }
    let names = s.st.dolphin_names(&s.entry(mario)).unwrap().join("\n");
    s.add("mario_dolphin_names.txt", names.as_bytes());

    let file =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/reference/samples_GYQE01.json");
    if std::env::var_os("MSSB_SAMPLES_UPDATE").is_some() {
        let text = serde_json::to_string_pretty(&s.got).unwrap();
        fs::write(&file, text + "\n").unwrap();
        return;
    }
    let want: BTreeMap<String, String> =
        serde_json::from_str(&fs::read_to_string(&file).expect("reference file")).unwrap();
    let differ: Vec<&String> = want
        .keys()
        .chain(s.got.keys())
        .filter(|k| want.get(*k) != s.got.get(*k))
        .collect();
    assert!(differ.is_empty(), "changed: {differ:?}");
}

/// Yoshi Park's emblem and base rings share one grass picture and have masks of their own, and
/// second base uses the picture that the draw before it left bound.
#[test]
fn yoshi_park_masks_keep_their_pictures() {
    let Ok(game) = std::env::var("MSSB_GAME") else {
        eprintln!("MSSB_GAME not set, skipping");
        return;
    };
    let game = Game::detect(Some(Path::new(&game)), None);
    let st = Store::open(None, None, Some(game)).expect("store");
    let path = "stadium/yoshi_park.dat";
    let id = *st.paths.iter().find(|(_, p)| *p == path).expect(path).0;
    let e = st.by_id(id).unwrap().clone();
    let (m, pngs, ..) = st.export_model(&e, 3, &ModelOpts::default()).unwrap();
    let pair = |mesh: usize, draw: usize| {
        let p = m.meshes[mesh].draws[draw].picture.as_ref().expect("masked");
        (p.mask.expect("mask"), p.texture)
    };
    assert_eq!((pair(0, 90), pair(0, 94)), ((15, 6), (17, 12)));
    assert!((156..163).all(|d| pair(2, d) == (17, 6)));
    assert!([6, 12, 15, 17]
        .iter()
        .all(|&t| pngs.iter().any(|(i, _)| i == t)));
}

/// The console draws triangles whose corners run clockwise, and model files hold them the other
/// way round. The normals in the game's files say which side is out: a mesh here and there has
/// its own upside down (the Paratroopas' right wing), so this looks at all of them together.
#[test]
fn exported_triangles_face_outwards() {
    let Ok(game) = std::env::var("MSSB_GAME") else {
        eprintln!("MSSB_GAME not set, skipping");
        return;
    };
    let game = Game::detect(Some(Path::new(&game)), None);
    let st = Store::open(None, None, Some(game)).expect("store");
    let (mut out, mut inwards) = (0u32, 0u32);
    for e in &st.entries {
        for md in st.models(e).unwrap_or_default() {
            let m = st.model(e, md.section, true, None).unwrap();
            for mesh in &m.meshes {
                for t in mesh.draws.iter().flat_map(|d| d.outward()) {
                    let at =
                        |set: &[[f64; 3]], i: Option<usize>| i.and_then(|i| set.get(i).copied());
                    let p = t.map(|k| at(&mesh.positions, k.0));
                    let n = t.map(|k| at(&mesh.normals, k.1));
                    let ([Some(a), Some(b), Some(c)], [Some(x), Some(y), Some(z)]) = (p, n) else {
                        continue;
                    };
                    let (u, v) = (minus(b, a), minus(c, a));
                    let face = [
                        u[1] * v[2] - u[2] * v[1],
                        u[2] * v[0] - u[0] * v[2],
                        u[0] * v[1] - u[1] * v[0],
                    ];
                    let same: f64 = (0..3).map(|i| face[i] * (x[i] + y[i] + z[i])).sum();
                    out += u32::from(same > 0.0);
                    inwards += u32::from(same < 0.0);
                }
            }
        }
    }
    assert!(out > 1_000_000, "{out} triangles");
    assert!(
        inwards * 100 < out,
        "{inwards} face inwards, {out} outwards"
    );
}

fn minus(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
