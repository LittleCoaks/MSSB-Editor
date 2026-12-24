//! Reads every table of a decomp folder that nobody has edited. The source has to say what
//! the disc holds, or the editor would show a wrong value and count the table as changed.
//!
//! `MSSB_DECOMP=<folder> cargo test --release -p mssb-core --test decomp_tables`, with the
//! index made from the same commit.

use std::path::PathBuf;

use mssb_core::game::Game;
use mssb_core::store::Store;
use mssb_core::values::Values;

#[test]
fn the_source_says_what_the_disc_holds() {
    let Some(root) = std::env::var_os("MSSB_DECOMP").map(PathBuf::from) else {
        eprintln!("skipped: set MSSB_DECOMP to a decomp folder with the disc extracted");
        return;
    };
    for release in ["GYQE01", "GYQJ01", "GYQP01"] {
        // a folder can have the files of some releases only
        if !root.join("orig").join(release).join("sys").is_dir() {
            eprintln!("skipped {release}: its disc isn't extracted");
            continue;
        }
        let game = Game::open_project(&root, Some(release));
        let st = Store::open(None, None, Some(game)).unwrap();
        let values = Values::open(&st.game, &st.layout).unwrap();
        assert!(values.list().version_ok, "{release}: no tables");
        let changed = values.modified();
        let n = changed.len();
        assert!(changed.is_empty(), "{release}, {n} tables: {changed:?}");
    }
}
