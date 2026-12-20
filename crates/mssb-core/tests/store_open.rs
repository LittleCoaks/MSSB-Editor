//! Opens the Store on a real game. Skips unless MSSB_GAME names a disc image or folder.

use mssb_core::game::Game;
use mssb_core::store::Store;
use std::path::Path;

#[test]
fn opens_and_reads_every_entry() {
    let Ok(path) = std::env::var("MSSB_GAME") else {
        eprintln!("MSSB_GAME not set, skipping");
        return;
    };
    let game = Game::detect(Some(Path::new(&path)), None);
    let st = Store::open(None, None, Some(game)).expect("store");
    assert!(st.indexed());
    assert!(!st.index_stale());
    let disc = st.entries.iter().filter(|e| e.archive == "disc").count();
    eprintln!("{} entries, {} disc", st.entries.len(), disc);
    let mut bytes = 0usize;
    for e in &st.entries {
        let d = st
            .data(e)
            .unwrap_or_else(|err| panic!("entry {}: {err:#}", e.id));
        assert_eq!(d.len() as u64, e.size, "entry {}", e.id);
        st.info(e)
            .unwrap_or_else(|err| panic!("entry {} info: {err:#}", e.id));
        bytes += d.len();
    }
    eprintln!("{bytes} bytes decompressed");
    let mut st = st;
    let before: Vec<String> = st
        .entries
        .iter()
        .filter(|e| e.archive == "disc")
        .map(|e| e.category.clone())
        .collect();
    assert!(before.iter().all(|c| c == "music"), "{before:?}");
    st.refresh_disc_entries();
    let after: Vec<String> = st
        .entries
        .iter()
        .filter(|e| e.archive == "disc")
        .map(|e| e.category.clone())
        .collect();
    assert_eq!(before, after);
    assert_eq!(
        st.get("0x00000000").map(|e| e.id).ok(),
        st.entries
            .iter()
            .find(|e| e.name == "00000000")
            .map(|e| e.id)
    );
}
