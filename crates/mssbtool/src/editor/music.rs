//! `music`: list, install, restore and export custom tracks.

use std::path::PathBuf;

use anyhow::Result;

use mssb_core::config;
use mssb_core::music::{self, installer, status};

use super::{dest_or, exit_with_message, flush_stdout, rsplit_stem, MusicCmd};

/// Python's `cmd_music`.
pub fn run(root: Option<PathBuf>, cmd: MusicCmd) -> Result<()> {
    let root = match root {
        Some(r) if !r.as_os_str().is_empty() => Some(music::set_game_root(&r)?),
        _ => music::game_root(),
    };
    match cmd {
        MusicCmd::Root => {
            match &root {
                Some(r) => println!("{}", r.display()),
                None => println!(
                    "no game root found: run `mssbtool editor dump` or `mssbtool editor music root <folder>`"
                ),
            }
            Ok(())
        }
        cmd => {
            let Some(root) = root else {
                exit_with_message(
                    "no game dump found. Run `python -m zzzzdat dump --only snd/` (plus sys/) or \
                     `python -m zzzzdat music --root <dump> ...`",
                );
            };
            match cmd {
                MusicCmd::Root => Ok(()),
                MusicCmd::List => list(&root),
                MusicCmd::Install {
                    audio,
                    track,
                    no_pad,
                } => install(&audio, &root, &track, !no_pad),
                MusicCmd::Restore { track } => {
                    music::restore(&root, &track)?;
                    println!("restored {track}");
                    Ok(())
                }
                MusicCmd::Export { track, out } => {
                    let default =
                        config::extract_dir().join(format!("{}.wav", rsplit_stem(&track)));
                    let out = dest_or(out, default);
                    if let Some(parent) = out.parent() {
                        if !parent.as_os_str().is_empty() {
                            std::fs::create_dir_all(parent)?;
                        }
                    }
                    installer::extract(&root, &track, &out)?;
                    println!("{}", out.display());
                    Ok(())
                }
            }
        }
    }
}

fn list(root: &std::path::Path) -> Result<()> {
    println!("game root: {}", root.display());
    println!(
        "{:20} {:24} {:16} {:9} {:>10} {:>10} note",
        "file", "track", "type", "status", "size", "stock"
    );
    for t in status(root)? {
        let state = if !t.exists {
            "missing"
        } else if t.modified {
            "modified"
        } else if t.custom {
            "custom"
        } else {
            "stock"
        };
        let note = if t.mismatch {
            "SIZE != DOL table"
        } else if t.in_table || t.custom {
            ""
        } else {
            "not in DOL table"
        };
        let stock = match t.stock_size {
            Some(v) if v != 0 => v.to_string(),
            _ => "-".to_string(),
        };
        println!(
            "{:20} {:24} {:16} {:9} {:>10} {:>10} {}",
            t.file, t.label, t.category, state, t.size, stock, note
        );
    }
    Ok(())
}

fn install(audio: &std::path::Path, root: &std::path::Path, track: &str, pad: bool) -> Result<()> {
    let mut prog = |done: usize, total: usize| {
        print!("\r  encoding {:3}%", 100 * done / total.max(1));
        flush_stdout();
    };
    let r = music::install(audio, root, track, Some(&mut prog), pad)?;
    println!();
    let resampled = if r.resampled {
        format!(", resampled from {} Hz", r.source_rate)
    } else {
        String::new()
    };
    println!(
        "wrote {} ({} bytes, {:.1} s{resampled})",
        r.destination.display(),
        super::commas(r.bytes as u64),
        r.seconds
    );
    if let Some(b) = &r.backup {
        println!("original backed up to {}", b.display());
    }
    if r.padded {
        println!("padded with silence to the stock length");
    }
    if r.truncated {
        println!("WARNING: longer than the stock track; the game will loop at the stock length");
    }
    if !r.gecko.is_empty() {
        println!("Gecko lines for a tight loop / full length:");
        for g in &r.gecko {
            println!("  {g}");
        }
    }
    Ok(())
}
