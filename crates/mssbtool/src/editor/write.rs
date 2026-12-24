//! The editor's commands that write: the index, dumps, replacements and clones.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Result;

use mssb_core::anim_import::{self, Ask};
use mssb_core::change;
use mssb_core::clone::Cloner;
use mssb_core::config;
use mssb_core::edit::Editor;
use mssb_core::foldiso;
use mssb_core::formats;
use mssb_core::game::{current_game, dump_iso};
use mssb_core::index;
use mssb_core::model_import;
use mssb_core::park_collision;
use mssb_core::project::Replaced;
use mssb_core::store::Store;
use mssb_core::texedit::replace_texture as replace_texture_png;
use mssb_core::{thumbs, twins};

use super::commas;

fn open() -> Result<Store> {
    Store::open(None, None, None)
}

/// Python's `annotate` command: the unreferenced-file analysis on the index,
/// written back to the index file.
pub fn annotate() -> Result<()> {
    let store = open()?;
    let mut ents = index::load_index(&store.index_path)?;
    let known = match store.game.version.as_ref() {
        Some(v) if !v.us() => BTreeMap::new(),
        _ => index::load_known_names(&config::index_dir().join("known_names.json"))?,
    };
    for e in ents.iter_mut() {
        if e.archive == "ZZZZ.dat" {
            e.known = known.get(&e.offset).cloned().unwrap_or_default();
            if e.kind == "unknown" {
                // cheap re-check for formats learnt since the index was built
                if let Ok(data) = store.data(e) {
                    if let Ok(fi) = formats::identify(&data) {
                        e.kind = fi.kind.to_string();
                        let label = fi.label();
                        if !label.is_empty() {
                            e.label = label;
                        }
                    }
                }
            }
        }
    }
    let data = |e: &index::Entry| store.data(e).map(|d| d.as_ref().clone());
    twins::annotate(&data, &mut ents, &mut |s| println!("{s}"));
    let meta = index::load_meta(&store.index_path);
    index::save_index(&ents, &store.index_path, Some(&meta))?;
    println!("wrote {}", store.index_path.display());
    Ok(())
}

/// Python's `index` command: rebuilds this game's asset index.
pub fn index(verify: bool, classify: bool, scan: bool) -> Result<()> {
    let mut store = open()?;
    let name = store
        .game
        .version
        .as_ref()
        .map(|v| v.name.clone())
        .unwrap_or_else(|| "this game".to_string());
    println!("indexing {name} -> {}", store.index_path.display());
    store.rebuild_index(verify, classify, scan, &mut |s| println!("{s}"))?;
    Ok(())
}

/// Python's `thumbs` command.
pub fn thumbs(force: bool) -> Result<()> {
    let store = open()?;
    let n = thumbs::build_all(&store, &mut |s| println!("{s}"), force, None, None)?;
    println!("{n} thumbnails written");
    Ok(())
}

/// Python's `dump` command.
pub fn dump(out: Option<PathBuf>, only: Option<String>) -> Result<()> {
    let dest = dump_iso(
        out.as_deref(),
        only.as_deref(),
        &mut |s| println!("{s}"),
        None,
        None,
    )?;
    println!(
        "dumped to {} (now paired with the ISO for editing)",
        dest.display()
    );
    Ok(())
}

pub fn make_iso(out: &Path) -> Result<()> {
    let out = std::path::absolute(out)?;
    foldiso::write(&current_game(), &out, &mut |_, _| {})?;
    println!("{} has the game with your edits", out.display());
    Ok(())
}

/// The `_where` line for a replacement.
fn where_text(r: &Replaced) -> String {
    match r {
        Replaced::Project(p) => format!(
            "saved to {}; build the decomp folder to put it in the ISO",
            p.path
        ),
        Replaced::Disc(d) => format!(
            "entry written {}, {} descriptor(s) updated",
            if d.in_place {
                "in place"
            } else {
                "appended to ZZZZ.dat"
            },
            d.descriptors
        ),
    }
}

/// Python's `replace` command.
pub fn replace(entry: &str, file: &Path) -> Result<()> {
    let mut store = open()?;
    let e = store.get(entry)?.clone();
    let data = fs::read(file)?;
    let (r, done) = change::replace(&mut store, e.id, &data)?;
    match &r {
        Replaced::Project(_) => println!("replaced entry {}: {}", e.id, where_text(&r)),
        Replaced::Disc(d) => println!(
            "replaced entry {}: {} bytes -> {} on disc at {:#x} ({}), {} descriptor(s) updated",
            e.id,
            commas(d.size),
            commas(d.disc_size),
            d.offset,
            if d.in_place {
                "in place"
            } else {
                "appended to ZZZZ.dat"
            },
            d.descriptors
        ),
    }
    others(&store, e.id, &done);
    Ok(())
}

/// Says which other files changed along with one.
fn others(store: &Store, id: u64, done: &change::Done) {
    for (i, r) in done.iter().filter(|(i, _)| *i != id) {
        let path = store.paths.get(i).map(String::as_str).unwrap_or_default();
        let what = if r.is_some() { "changed" } else { "restored" };
        println!("  {what} along with it: entry {i} {path}");
    }
}

/// Puts a glTF file in place of a model.
pub fn replace_model(entry: &str, section: usize, glb: &Path) -> Result<()> {
    let mut store = open()?;
    let e = store.get(entry)?.clone();
    let made = model_import::import(&store, &e, section, &fs::read(glb)?)?;
    let changes = change::replacing(&store, &made.files)?;
    let done = change::change_all(&mut store, &changes)?;
    println!(
        "model {section} of entry {}: {} triangles, {} new texture(s)",
        e.id,
        commas(made.triangles as u64),
        made.textures,
    );
    others(&store, e.id, &done);
    for n in made.notes {
        println!("  {n}");
    }
    Ok(())
}

/// Puts a glTF file's animation in place of one of the game's.
pub fn replace_animation(entry: &str, ask: &Ask, glb: &Path) -> Result<()> {
    let mut store = open()?;
    let e = store.get(entry)?.clone();
    let made = anim_import::import(&store, &e, ask, &fs::read(glb)?)?;
    let was = store.get(&made.id.to_string())?.size;
    println!(
        "{} in entry {}: {} bones move in another way, {} frames, file {} -> {} bytes",
        made.name,
        made.id,
        made.bones,
        made.length,
        commas(was),
        commas(made.data.len() as u64),
    );
    let (_, done) = change::replace(&mut store, made.id, &made.data)?;
    others(&store, made.id, &done);
    for n in made.notes {
        println!("  {n}");
    }
    Ok(())
}

/// Puts the surfaces of a glTF file in place of a stadium's collision.
pub fn replace_collision(entry: &str, glb: &Path) -> Result<()> {
    let mut store = open()?;
    let e = store.get(entry)?.clone();
    let made = park_collision::import(&store, &e, &fs::read(glb)?)?;
    let (r, _) = change::replace(&mut store, e.id, &made.data)?;
    println!(
        "collision of entry {}: {} triangles; {}",
        e.id,
        commas(made.triangles as u64),
        where_text(&r)
    );
    for (name, n) in made.surfaces {
        println!("  {name}: {}", commas(n as u64));
    }
    for n in made.notes {
        println!("  {n}");
    }
    Ok(())
}

/// Writes a stadium's collision to a glTF file.
pub fn collision(entry: &str, out: &Path) -> Result<()> {
    let store = open()?;
    fs::write(out, park_collision::export(&store, store.get(entry)?)?)?;
    println!("wrote {}", out.display());
    Ok(())
}

/// Python's `replace-texture` command.
pub fn replace_texture(entry: &str, texture: i64, png: &Path) -> Result<()> {
    let mut store = open()?;
    let e = store.get(entry)?.clone();
    let data = store.data(&e)?;
    let fi = store.info(&e)?;
    let image = fs::read(png)?;
    let (new, info) = replace_texture_png(&data, &fi, texture, &image, false)?;
    let (r, done) = change::replace(&mut store, e.id, &new)?;
    let mut line = format!(
        "texture {} of entry {}: {}x{} {}, {} level(s)",
        info.n, e.id, info.width, info.height, info.fmt, info.levels
    );
    if info.resized {
        line += &format!(
            ", resized from {}x{}",
            info.source_size.0, info.source_size.1
        );
    }
    if info.palette != 0 {
        line += &format!(", {} palette colours", info.palette);
    }
    println!("{line}; {}", where_text(&r));
    others(&store, e.id, &done);
    Ok(())
}

/// Python's `clone-character` command.
pub fn clone_character(source: usize, target: usize, copy: bool) -> Result<()> {
    let store = open()?;
    let mut ed = Editor::new(&store.game)?;
    let r = Cloner::new(&mut ed)?.clone_slot(source, target, copy)?;
    println!(
        "slot {target} now plays as slot {source}: {} files copied ({} bytes appended), {} ARAM entries copied in place, {} descriptors shared",
        r.copied,
        commas(r.appended_bytes),
        r.inplace.len(),
        r.shared
    );
    Ok(())
}

/// Python's `restore-character` command.
pub fn restore_character(target: usize) -> Result<()> {
    let store = open()?;
    let mut ed = Editor::new(&store.game)?;
    Cloner::new(&mut ed)?.restore(target)?;
    println!("slot {target} restored");
    Ok(())
}

/// Python's `restore-entry` command.
pub fn restore_entry(entry: &str) -> Result<()> {
    let mut store = open()?;
    let id = store.get(entry)?.id;
    let changes = change::restoring(&store, id)?;
    let done = change::change_all(&mut store, &changes)?;
    println!("restored entry {id}");
    others(&store, id, &done);
    Ok(())
}
