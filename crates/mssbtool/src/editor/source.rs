//! `update-source-index`: rebuild `index/source_<ID>.json`, one for each release, from a
//! mssb-dtk checkout. A file says where each data symbol is defined and which C files use it.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result};

use mssb_core::config::package_data_dir;
use mssb_core::soundnames::{self, SoundNames};
use mssb_core::srcindex::{self, SourceIndex};

/// The commit of a checkout: `git rev-parse HEAD` when it is a git repo, else its COMMIT file.
fn commit_of(folder: &Path) -> Result<String> {
    if folder.join(".git").exists() {
        let out = Command::new("git")
            .arg("-C")
            .arg(folder)
            .args(["rev-parse", "HEAD"])
            .output();
        if let Ok(out) = out {
            let hash = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if out.status.success() && !hash.is_empty() {
                return Ok(hash);
            }
        }
    }
    let file = folder.join("COMMIT");
    fs::read_to_string(&file)
        .map(|s| s.trim().to_string())
        .with_context(|| format!("no git commit or COMMIT file in {}", folder.display()))
}

/// Writes the index. Each symbol gets its own line, so the file stays easy to diff.
fn write_index(index: &SourceIndex, dest: &Path) -> Result<usize> {
    let mut out = String::new();
    out.push_str("{\"commit\":");
    out.push_str(&serde_json::to_string(&index.commit)?);
    out.push_str(",\"symbols\":[\n");
    for (i, sym) in index.symbols.iter().enumerate() {
        if i > 0 {
            out.push_str(",\n");
        }
        out.push_str(&serde_json::to_string(sym)?);
    }
    out.push_str("\n],\"structs\":{\n");
    for (i, (name, s)) in index.structs.iter().enumerate() {
        if i > 0 {
            out.push_str(",\n");
        }
        let name = serde_json::to_string(name)?;
        out.push_str(&format!("{name}:{}", serde_json::to_string(s)?));
    }
    out.push_str("\n},\"names\":[\n");
    for (i, set) in index.names.iter().enumerate() {
        if i > 0 {
            out.push_str(",\n");
        }
        out.push_str(&serde_json::to_string(set)?);
    }
    out.push_str("\n]}\n");
    if let Some(dir) = dest.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(dest, out.as_bytes())?;
    Ok(out.len())
}

/// `mssbtool editor update-source-index <folder>`.
pub fn update_source_index(folder: PathBuf) -> Result<()> {
    let commit = commit_of(&folder)?;
    for key in srcindex::VERSIONS {
        update_one(&folder, commit.clone(), key)?;
    }
    update_sound_names(&folder)
}

/// Reads the names of the sounds. An older checkout has none, and keeps the ones there are.
fn update_sound_names(folder: &Path) -> Result<()> {
    let file = folder.join(soundnames::HEADER);
    if !file.is_file() {
        println!("No {} in {}", soundnames::HEADER, folder.display());
        return Ok(());
    }
    let names = SoundNames::parse(&fs::read_to_string(&file)?)?;
    let mut text = serde_json::to_string_pretty(&names)?;
    text.push('\n');
    fs::write(soundnames::path(), text)?;
    println!(
        "Wrote index/sound_names.json: {} groups and {} sound effects",
        names.groups.len(),
        names.effects.len()
    );
    Ok(())
}

fn update_one(folder: &Path, commit: String, key: &str) -> Result<()> {
    let old = srcindex::load(key)?;
    let index = SourceIndex::build(folder, commit, key)?;
    let dest = srcindex::path(key);
    let bytes = write_index(&index, &dest)?;

    let with_def = index.symbols.iter().filter(|s| s.file.is_some()).count();
    let typed = index.symbols.iter().filter(|s| s.ty.is_some()).count();
    let with_uses = index.symbols.iter().filter(|s| s.uses_total > 0).count();
    let shown = dest
        .strip_prefix(package_data_dir())
        .unwrap_or(&dest)
        .display()
        .to_string();
    println!(
        "Wrote {shown} ({bytes} bytes): {} symbols, {with_def} with a definition, {typed} typed, {with_uses} with uses, from {}",
        index.symbols.len(),
        folder.display()
    );
    if !old.symbols.is_empty() {
        report(&srcindex::compare(&old, &index), key);
    }
    Ok(())
}

/// Says which tables the new index takes out of editing. A cleanup in the decomp can do that
/// without anyone noticing.
fn report(m: &srcindex::Moves, key: &str) {
    let list = |what: &str, names: &[String]| {
        if !names.is_empty() {
            println!("{key}: {} {what}: {}", names.len(), names.join(", "));
        }
    };
    let renamed: Vec<String> = m
        .renamed
        .iter()
        .map(|(a, b)| format!("{a} -> {b}"))
        .collect();
    list("renamed", &renamed);
    println!(
        "{key}: {} tables can be edited that couldn't before",
        m.gained.len()
    );
    list("CAN'T BE EDITED ANY MORE", &m.lost);
    if m.lost.is_empty() {
        println!("{key}: no table was lost");
    }
}
