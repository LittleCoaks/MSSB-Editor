//! The files that change along with a character's, on the real game.
//!
//! Skips unless `MSSB_GAME` names a disc image or an extracted game. Nothing is written.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use mssb_core::buffers;
use mssb_core::game::Game;
use mssb_core::store::Store;
use mssb_core::texedit::replace_texture;
use mssb_core::together::{plan, Change};

fn picture(w: usize, h: usize) -> Vec<u8> {
    mssb_core::gx::to_png(w, h, &[200, 30, 40, 255].repeat(w * h)).unwrap()
}

#[test]
fn every_colour_can_have_larger_textures() {
    let Ok(path) = std::env::var("MSSB_GAME") else {
        eprintln!("MSSB_GAME not set, skipping");
        return;
    };
    let st = Store::open(None, None, Some(Game::detect(Some(Path::new(&path)), None))).unwrap();
    let id_of = |path: &str| st.paths.iter().find(|(_, p)| *p == path).map(|(id, _)| *id);

    // a file that stays as it is needs no other
    let mut colours = Vec::new();
    for (&id, path) in st.paths.iter().filter(|(_, p)| p.contains("char/")) {
        let data = st.data(st.by_id(id).unwrap()).unwrap();
        let asked = BTreeMap::from([(id, Change::Write(data))]);
        assert_eq!(plan(&st, &asked).unwrap(), asked, "{path}");
        if let Some(p) = path
            .strip_prefix("aram/")
            .filter(|p| p.ends_with("textures.dat"))
        {
            colours.push((id, p.replace("textures.dat", "model.dat")));
        }
    }
    assert_eq!(colours.len(), 21);

    for (skin, model) in colours {
        let id = id_of(&model).unwrap();
        let e = st.by_id(id).unwrap();
        let fi = st.info(e).unwrap();
        let (_, t) = fi.all_textures()[0];
        let png = picture((t.width * 2).min(1024), (t.height * 2).min(1024));
        let (data, _) = replace_texture(&st.data(e).unwrap(), &fi, 0, &png, true).unwrap();
        let asked = BTreeMap::from([(id, Change::Write(Arc::new(data)))]);
        let all = plan(&st, &asked).unwrap();
        assert!(all.contains_key(&skin), "{model}");
        let new: BTreeMap<u64, Arc<Vec<u8>>> = all
            .into_iter()
            .map(|(i, c)| match c {
                Change::Write(d) => (i, d),
                Change::Restore => panic!("{model}: {i} is restored"),
            })
            .collect();
        buffers::check(&st, &new).unwrap();
        // the same pictures in every file but the two that were changed
        for (&i, d) in new.iter().filter(|(i, _)| ![id, skin].contains(i)) {
            let old = st.info(st.by_id(i).unwrap()).unwrap();
            let now = mssb_core::formats::identify(d).unwrap();
            let sizes = |f: &mssb_core::formats::FileInfo| -> Vec<(usize, usize)> {
                let all = f.all_textures();
                all.iter().map(|(_, t)| (t.width, t.height)).collect()
            };
            assert_eq!(sizes(&old), sizes(&now), "{model}: {}", st.paths[&i]);
            assert_eq!(old.sections.len(), now.sections.len(), "{model}");
        }
    }
}
