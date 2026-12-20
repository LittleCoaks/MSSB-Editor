//! `update-asset-list`: refresh `index/assets_GYQE01.txt` from mssb-dtk's
//! asset list (a checkout, or GitHub when no folder is given).

use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};

use mssb_core::assetlist;
use mssb_core::config::package_data_dir;

const URL: &str =
    "https://raw.githubusercontent.com/ProjectRio/mssb-dtk/main/config/GYQE01/assets.txt";

/// Python's `tools/update_asset_list.py`.
pub fn update_asset_list(src: Option<PathBuf>) -> Result<()> {
    let (text, whence) = match src {
        Some(folder) => {
            let path = folder.join("config").join("GYQE01").join("assets.txt");
            let raw =
                fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
            // Python's read_text() translates line endings to \n
            let text = raw.replace("\r\n", "\n").replace('\r', "\n");
            let whence = path.display().to_string();
            (text, whence)
        }
        None => {
            let agent = ureq::Agent::new_with_config(
                ureq::Agent::config_builder()
                    .timeout_global(Some(Duration::from_secs(30)))
                    .build(),
            );
            let text = agent
                .get(URL)
                .call()
                .with_context(|| format!("downloading {URL}"))?
                .body_mut()
                .read_to_string()?;
            (text, URL.to_string())
        }
    };
    let files = assetlist::parse(&text)?;
    let dest = assetlist::list_path(assetlist::LIST_VERSION);
    fs::write(&dest, text.as_bytes())?;
    let shown = dest
        .strip_prefix(package_data_dir())
        .unwrap_or(&dest)
        .display()
        .to_string();
    println!("Wrote {shown}: {} files, from {whence}", files.len());
    Ok(())
}
