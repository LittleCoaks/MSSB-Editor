//! The installers hold every file the editor reads from `index/`. A development build finds
//! them in the repo, so one that is left out would only be missed by people who install it.

use std::fs;
use std::path::Path;

use serde_json::Value;

#[test]
fn the_installers_have_every_index_file() {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let config = fs::read_to_string(here.join("tauri.conf.json")).unwrap();
    let config: Value = serde_json::from_str(&config).unwrap();
    let packed = config["bundle"]["resources"].as_object().unwrap();
    for f in fs::read_dir(here.join("../../index")).unwrap() {
        let name = f.unwrap().file_name().into_string().unwrap();
        assert_eq!(
            packed.get(&format!("../../index/{name}")),
            Some(&Value::from(format!("index/{name}"))),
            "index/{name} is not in the installers"
        );
    }
}
