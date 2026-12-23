//! A new copy of mssb-dtk can be opened before a disc is extracted into it: the page that
//! asks for the disc shows only once it is. A file of its own, since it sets the config folder.

use std::fs;

use mssb_core::game::{current_game, set_game};

#[test]
fn a_folder_without_its_disc_can_be_opened() {
    let dir = std::env::temp_dir().join(format!("mssb-new-folder-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let root = dir.join("mod");
    fs::create_dir_all(root.join("config/GYQE01")).unwrap();
    fs::write(root.join("configure.py"), "").unwrap();
    fs::write(root.join("config/GYQE01/assets.txt"), "").unwrap();
    std::env::set_var("MSSB_EDITOR_HOME", dir.join("home"));

    assert!(set_game(&root, None).unwrap().needs_disc());
    assert!(current_game().needs_disc());
    assert!(set_game(&dir.join("nothing"), None).is_err());
    assert!(current_game().needs_disc());
    fs::remove_dir_all(dir).unwrap();
}
