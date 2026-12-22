//! The editor's read-only commands, and the ones that only write into an
//! output folder (extract, model, textures, wav, soundfont).

use std::fs;
use std::path::PathBuf;

use anyhow::Result;
use serde_json::Value;

use mssb_core::config;
use mssb_core::edit::Editor;
use mssb_core::game::{current_game, set_game};
use mssb_core::gltf::py_repr;
use mssb_core::store::media::ExtractOpts;
use mssb_core::store::Store;
use mssb_core::{clone, index, layout};

use super::{dest_or, fmt_size, py_str, rsplit_stem};

fn open() -> Result<Store> {
    Store::open(None, None, None)
}

pub fn list(
    kind: Option<String>,
    module: Option<String>,
    grep: Option<String>,
    all: bool,
) -> Result<()> {
    let store = open()?;
    let mut ents: Vec<&mssb_core::index::Entry> = store
        .entries
        .iter()
        .filter(|e| all || e.archive != "aaaa.dat")
        .collect();
    if let Some(k) = kind.filter(|k| !k.is_empty()) {
        ents.retain(|e| e.kind == k);
    }
    if let Some(m) = module.filter(|m| !m.is_empty()) {
        ents.retain(|e| e.module() == m);
    }
    if let Some(g) = grep.filter(|g| !g.is_empty()) {
        let g = g.to_lowercase();
        ents.retain(|e| {
            let path = store.paths.get(&e.id).map(String::as_str).unwrap_or("");
            e.symbol().to_lowercase().contains(&g)
                || e.name.contains(&g)
                || e.known.to_lowercase().contains(&g)
                || path.contains(&g)
                || e.names.iter().any(|n| n.to_lowercase().contains(&g))
        });
    }
    println!(
        "{:>5} {:>10} {:>8} {:>8} {:1} {:10} {:>4} {:>3} {:44} symbol",
        "id", "offset", "size", "disc", "c", "kind", "tex", "aud", "path"
    );
    for e in &ents {
        let path = store.paths.get(&e.id).map(String::as_str).unwrap_or("");
        println!(
            "{:5} {:#10x} {:>8} {:>8} {} {:10} {:4} {:3} {:44} {}",
            e.id,
            e.offset,
            fmt_size(e.size),
            fmt_size(e.disc_size),
            if e.compressed() { 'z' } else { '-' },
            e.kind,
            e.ntex,
            e.naud,
            path,
            e.symbol()
        );
    }
    println!("{} entries", ents.len());
    Ok(())
}

pub fn info(entry: &str, max_textures: usize) -> Result<()> {
    let store = open()?;
    let e = store.get(entry)?;
    let comp = if e.compressed() {
        format!("LZSS L={} R={}", e.lookback_bits, e.repeat_bits)
    } else {
        "stored".to_string()
    };
    println!(
        "entry {}  {} @ {:#x}  disc {:#x}  size {:#x}  {}",
        e.id, e.archive, e.offset, e.disc_size, e.size, comp
    );
    println!("kind: {}", e.kind);
    if !e.known.is_empty() {
        println!("known as: {}", e.known);
    }
    if !e.names.is_empty() {
        println!("names: {}", e.names.join(", "));
    }
    for r in &e.refs {
        println!("  ref: {r}");
    }
    let fi = store.info(e)?;
    if let Some(h) = &fi.hvqm4 {
        println!("  version: {}", h.version);
        println!("  width: {}", h.width);
        println!("  height: {}", h.height);
        println!("  video_frames: {}", h.video_frames);
        println!("  audio_frames: {}", h.audio_frames);
        println!("  usec_per_frame: {}", h.usec_per_frame);
        // Python gives the int 0 when there is no frame time
        let fps = if h.usec_per_frame == 0 {
            "0".to_string()
        } else {
            py_repr(h.fps)
        };
        println!("  fps: {fps}");
        println!("  audio_hz: {}", h.audio_hz);
        println!("  body_size: {}", h.body_size);
    }
    for s in &fi.sections {
        println!(
            "  section {:2} @ {:#8x} size {:#8x} magic {:#010x} {}{}",
            s.index,
            s.offset,
            s.size,
            s.magic,
            s.kind,
            if s.textures.is_empty() {
                String::new()
            } else {
                format!(" ({} textures)", s.textures.len())
            }
        );
    }
    for md in store.models(e)? {
        println!(
            "  model: section {} @ {:#x}: {} ({} triangles, {} textures)",
            md.section,
            md.offset,
            md.meshes.join(", "),
            md.triangles,
            md.textures.len()
        );
    }
    for (n, st) in fi.audio.iter().enumerate() {
        println!(
            "  audio {n}: {} {} Hz {}ch {} s @ {:#x}{}",
            st.kind,
            st.rate,
            st.channels,
            py_repr(st.seconds),
            st.pos,
            if st.looped { " loop" } else { "" }
        );
    }
    let texs = fi.all_textures();
    for (n, (_, t)) in texs.iter().enumerate() {
        if n >= max_textures {
            println!("  ... {} more textures", texs.len() - n);
            break;
        }
        let tlut = if t.tlut_count != 0 {
            format!(" tlut {}x{}", t.tlut_count, t.tlut_fmt)
        } else {
            String::new()
        };
        println!(
            "  tex {:3}: {}x{} {} mips={} @ {:#x}{}",
            n,
            t.width,
            t.height,
            t.fmt_name(),
            t.mips,
            t.abs_data_offset(),
            tlut
        );
    }
    Ok(())
}

pub fn hexdump(entry: &str, offset: u64, length: u64, raw: bool) -> Result<()> {
    let store = open()?;
    let e = store.get(entry)?;
    let data: Vec<u8> = if raw {
        store.raw(e)?
    } else {
        store.data(e)?.as_ref().clone()
    };
    let mut off = usize::try_from(offset).unwrap_or(usize::MAX);
    let end = data.len().min(off.saturating_add(length as usize));
    while off < end {
        let row = &data[off..(off + 16).min(end)];
        let hex = row
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<Vec<_>>()
            .join(" ");
        let ascii: String = row
            .iter()
            .map(|&c| {
                if (32..127).contains(&c) {
                    c as char
                } else {
                    '.'
                }
            })
            .collect();
        println!("{off:08x}  {hex:<47}  {ascii}");
        off += 16;
    }
    Ok(())
}

pub fn extract(
    entries: &[String],
    out: Option<PathBuf>,
    raw: bool,
    png: bool,
    wav: bool,
    model: Option<String>,
    sf2: bool,
) -> Result<()> {
    let store = open()?;
    let dest = dest_or(out, config::extract_dir());
    let opts = ExtractOpts {
        raw,
        png,
        wav,
        model,
        dolphin_pack: false,
        sf2,
    };
    for name in entries {
        let e = store.get(name)?;
        for p in store.extract(e, &dest, &opts)? {
            println!("{}", p.display());
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn extract_all(
    out: Option<PathBuf>,
    kind: Option<String>,
    raw: bool,
    png: bool,
    wav: bool,
    model: Option<String>,
    sf2: bool,
    max_size: u64,
) -> Result<()> {
    let store = open()?;
    let dest = dest_or(out, config::extract_dir());
    let mut ents = store.zzzz_entries();
    if let Some(k) = kind.filter(|k| !k.is_empty()) {
        ents.retain(|e| e.kind == k);
    }
    let opts = ExtractOpts {
        raw,
        png,
        wav,
        model,
        dolphin_pack: false,
        sf2,
    };
    let (mut n, mut failed) = (0, 0);
    for e in ents {
        if e.size > max_size {
            println!("skip {} ({})", e.id, fmt_size(e.size));
            continue;
        }
        match store.extract(e, &dest, &opts) {
            Ok(_) => n += 1,
            Err(ex) => {
                failed += 1;
                eprintln!("entry {}: {ex:#}", e.id);
            }
        }
    }
    println!("extracted {n} entries to {}", dest.display());
    if failed > 0 {
        anyhow::bail!("{failed} entries could not be extracted");
    }
    Ok(())
}

pub fn model(entry: &str, format: &str, out: Option<PathBuf>) -> Result<()> {
    let store = open()?;
    let e = store.get(entry)?;
    let default =
        config::extract_dir().join(format!("{}_model", rsplit_stem(&store.file_name(e, None))));
    let dest = dest_or(out, default);
    for p in store.extract_models(e, &dest, format)? {
        println!("{}", p.display());
    }
    if store.models(e)?.is_empty() {
        println!("no GeoPalette sections in this entry");
    }
    Ok(())
}

pub fn soundfont(entry: &str, out: Option<PathBuf>) -> Result<()> {
    let store = open()?;
    let e = store.get(entry)?;
    let dest = dest_or(out, config::extract_dir());
    let paths = store.extract_soundfont(e, &dest)?;
    for p in &paths {
        println!("{}", p.display());
    }
    if paths.is_empty() {
        println!("this entry is not a MusyX group");
    }
    Ok(())
}

pub fn wav(
    entry: &str,
    n: Option<usize>,
    seconds: Option<f64>,
    out: Option<PathBuf>,
) -> Result<()> {
    let store = open()?;
    let e = store.get(entry)?;
    let default =
        config::extract_dir().join(format!("{}_wav", rsplit_stem(&store.file_name(e, None))));
    let dest = dest_or(out, default);
    let paths = match n {
        None => store.extract_audio(e, &dest, seconds)?,
        Some(n) => {
            fs::create_dir_all(&dest)?;
            let p = dest.join(format!("{n:02}.wav"));
            fs::write(&p, store.wav(e, n, seconds)?.as_slice())?;
            vec![p]
        }
    };
    for p in &paths {
        println!("{}", p.display());
    }
    Ok(())
}

pub fn textures(entry: &str, out: Option<PathBuf>) -> Result<()> {
    let store = open()?;
    let e = store.get(entry)?;
    let default =
        config::extract_dir().join(format!("{}_tex", rsplit_stem(&store.file_name(e, None))));
    let dest = dest_or(out, default);
    let paths = store.extract_textures(e, &dest, false)?;
    println!("{} textures -> {}", paths.len(), dest.display());
    Ok(())
}

pub fn game(path: Option<PathBuf>) -> Result<()> {
    let g = match path {
        Some(p) => {
            let g = set_game(&p, None)?;
            println!("game set");
            g
        }
        None => current_game(),
    };
    if let Value::Object(map) = g.describe() {
        for (k, v) in &map {
            println!("  {k:15} {}", py_str(v));
        }
    }
    Ok(())
}

pub fn tables() -> Result<()> {
    let store = open()?;
    let v = store.game.version.as_ref();
    let l = &store.layout;
    let name = v.map(|v| v.name.as_str()).unwrap_or("unknown build");
    let how = if l.resolved {
        "found in this DOL"
    } else {
        "assumed"
    };
    println!("{name}  ({}, addresses {how})", l.key);
    let ints: Vec<(&str, u64)> = vec![
        ("aram_chunk", l.aram_chunk),
        ("subfiles_va", l.subfiles_va),
        ("hand_table_va", l.hand_table_va),
        ("event_copy_va", l.event_copy_va),
        ("slot_table_va", l.slot_table_va),
        ("glove_va", l.glove_va),
        ("event_set_va", l.event_set_va),
        ("master_va", l.master_va),
        ("master_entries", l.master_entries as u64),
        ("stadium_va", l.stadium_va),
        ("stadiums", l.stadiums as u64),
        ("musyx_va", l.musyx_va),
        ("musyx_count", l.musyx_count as u64),
        ("rel_table_va", l.rel_table_va),
        ("rel_table_count", l.rel_table_count as u64),
        ("music_table_va", l.music_table_va),
        ("music_tracks", l.music_tracks as u64),
    ];
    // Python prints a value in hex when it is an int of at least 0x1000
    for (name, value) in &ints {
        if *value >= 0x1000 {
            println!("  {name:18} {value:#x}");
        } else {
            println!("  {name:18} {value}");
        }
    }
    // Python keeps the dict's order (menus, game, debug); the Rust map sorts by name
    let mut rels: Vec<(&String, &(u64, u64, u64))> = l.rels.iter().collect();
    rels.sort_by_key(|(m, _)| {
        ["menus", "game", "debug"]
            .iter()
            .position(|x| x == m)
            .unwrap_or(usize::MAX)
    });
    for (module, (off, cs, size)) in rels {
        println!(
            "  {:18} aaaa.dat {off:#x} +{cs:#x} -> {size:#x}",
            format!("{module}.rel")
        );
    }
    let problems = layout::check(l);
    if problems.is_empty() {
        println!("  looks consistent");
    } else {
        println!("  PROBLEM: {}", problems.join("; "));
    }
    Ok(())
}

pub fn characters() -> Result<()> {
    let store = open()?;
    let ed = Editor::new(&store.game).ok();
    for row in clone::slot_table(ed.as_ref()) {
        let mut note = String::new();
        if let Some(src) = row.clone_of {
            let copied = if row.copy == Some(true) {
                "copied"
            } else {
                "shared"
            };
            note = format!(
                "  <- clone of {src} {} ({copied})",
                row.clone_of_name.as_deref().unwrap_or("None")
            );
        }
        println!("{:2} {}{note}", row.slot, row.name);
    }
    Ok(())
}

pub fn modified() -> Result<()> {
    let store = open()?;
    let ids = store.modified_ids()?;
    let word = if ids.len() == 1 { "y" } else { "ies" };
    println!("{} modified entr{word}", ids.len());
    for i in ids {
        let name = match store.by_id(i) {
            Some(e) => {
                let symbol = e.symbol();
                let shown = [e.known.as_str(), e.label.as_str(), symbol.as_str()]
                    .into_iter()
                    .find(|s| !s.is_empty())
                    .unwrap_or("");
                shown.to_string()
            }
            None => "?".to_string(),
        };
        println!("  {i}: {name}");
    }
    Ok(())
}

pub fn layout() -> Result<()> {
    let store = open()?;
    let Some(archive) = store.archive.as_ref() else {
        anyhow::bail!("the layout needs ZZZZ.dat, which isn't readable here");
    };
    let mut ents: Vec<index::Entry> = store.zzzz_entries().into_iter().cloned().collect();
    ents.sort_by_key(|e| e.offset);
    let size = archive.size;
    let cov = index::coverage(&ents, size);
    let mut cur: u64 = 0;
    for e in &ents {
        if e.offset > cur + 0x800 {
            println!(
                "  GAP     {cur:#10x}-{:#10x} {:>8}",
                e.offset,
                fmt_size(e.offset - cur)
            );
        }
        println!(
            "  {:5} {:#10x}-{:#10x} {:>8} {:10} {}",
            e.id,
            e.offset,
            e.end(),
            fmt_size(e.disc_size),
            e.kind,
            e.symbol()
        );
        cur = cur.max(e.end());
    }
    if cur < size {
        println!(
            "  GAP     {cur:#10x}-{size:#10x} {:>8}",
            fmt_size(size - cur)
        );
    }
    println!(
        "covered {:.1} MB of {:.1} MB; {} gaps totalling {:.1} MB",
        cov.covered as f64 / 1e6,
        size as f64 / 1e6,
        cov.gaps,
        cov.gap_bytes as f64 / 1e6
    );
    Ok(())
}
