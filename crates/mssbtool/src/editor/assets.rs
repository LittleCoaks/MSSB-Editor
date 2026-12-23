//! `update-asset-list`: refresh `index/assets_<ID>.txt`, one for each release, from mssb-dtk's
//! asset lists (a checkout, or GitHub when no folder is given).

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};

use mssb_core::config::package_data_dir;
use mssb_core::{assetlist, decomp};

const URL: &str = "https://raw.githubusercontent.com/ProjectRio/mssb-dtk/main/config";

pub fn update_asset_list(src: Option<PathBuf>) -> Result<()> {
    for r in &decomp::RELEASES {
        update_one(src.as_deref(), r.key)?;
    }
    Ok(())
}

fn update_one(src: Option<&Path>, key: &str) -> Result<()> {
    let (text, whence) = match src {
        Some(folder) => {
            let path = folder.join("config").join(key).join("assets.txt");
            let raw =
                fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
            // Python's read_text() translates line endings to \n
            let text = raw.replace("\r\n", "\n").replace('\r', "\n");
            let whence = path.display().to_string();
            (text, whence)
        }
        None => {
            let url = format!("{URL}/{key}/assets.txt");
            let agent = ureq::Agent::new_with_config(
                ureq::Agent::config_builder()
                    .timeout_global(Some(Duration::from_secs(30)))
                    .build(),
            );
            let text = agent
                .get(&url)
                .call()
                .with_context(|| format!("downloading {url}"))?
                .body_mut()
                .read_to_string()?;
            (text, url)
        }
    };
    let files = assetlist::parse(&text)?;
    let dest = assetlist::list_path(key);
    fs::write(&dest, text.as_bytes())?;
    let shown = dest
        .strip_prefix(package_data_dir())
        .unwrap_or(&dest)
        .display()
        .to_string();
    println!("Wrote {shown}: {} files, from {whence}", files.len());
    Ok(())
}
