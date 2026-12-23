//! Port of zzzzdat/thumbs.py.
//!
//! Thumbnails and texture PNG cache. Decoding a texture means decompressing its whole
//! entry, so thumbnails are made once and kept as small PNGs. Nothing from the game
//! ships with the program: the cache is built from the user's own files.
//!
//! * `cache/<game key>/v2/thumbs/<id>.png`  - thumbnails
//! * `cache/<game key>/v2/tex/<id>_<n>.png` - full-size textures decoded on demand
//!
//! Both are safe to delete.
//!
//! `build_all` takes the store through the `ThumbStore` trait below. The store
//! (store/media.rs) implements it. Its reads take `&self`, like the store's.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use anyhow::{bail, Result};
use sha1::{Digest, Sha1};

use crate::config;
use crate::decomp;
use crate::formats::{FileInfo, Texture};
use crate::game::Game;
use crate::gx;

pub const THUMB_SIZE: usize = 96;

/// Bump when texture decoding changes.
pub const CACHE_VERSION: &str = "v2";

/// What `build_all` needs from an entry of the archive.
pub trait ThumbEntry {
    fn id(&self) -> u64;
    /// Textures found inside. Entries without any are skipped.
    fn ntex(&self) -> usize;
    /// Index of the texture that best represents the entry.
    fn thumb(&self) -> usize;
}

/// What `build_all` needs from the store (Python's `Store`). Reads take `&self`:
/// the store keeps its caches behind locks.
pub trait ThumbStore {
    type Entry: ThumbEntry;
    fn game(&self) -> &Game;
    /// Every entry of the archive, in order (Python's `zzzz_entries`).
    fn zzzz_entries(&self) -> Vec<Self::Entry>;
    /// The entry's decompressed bytes.
    fn data(&self, e: &Self::Entry) -> Result<Arc<Vec<u8>>>;
    /// The entry's file info (Python's `info`).
    fn info(&self, e: &Self::Entry) -> Result<Arc<FileInfo>>;
    /// Drop whatever the store kept for this entry (Python's `forget_memory`).
    fn forget_memory(&self, e: &Self::Entry);
}

/// The 12-hex-digit key of a game: the first six bytes of SHA-1 of its setting path, and the
/// release for a decomp folder that isn't open as the American one.
pub fn game_key(game: &Game) -> String {
    let mut setting = game
        .setting
        .as_ref()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| "None".to_string());
    if game.project() && game.release != &decomp::RELEASES[0] {
        setting.push('\0');
        setting.push_str(game.release.key);
    }
    Sha1::digest(setting.as_bytes())
        .iter()
        .take(6)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Throws away the pictures of a disc image that was written again since they were drawn,
/// as a build does each time.
pub fn forget_old_image(game: &Game) -> Result<()> {
    let Some(iso) = game
        .iso
        .as_ref()
        .filter(|_| !game.writable() && !game.project())
    else {
        return Ok(());
    };
    let Ok(m) = fs::metadata(iso) else {
        return Ok(());
    };
    let written = m
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |t| t.as_millis());
    let now = format!("{} {written}", m.len());
    let dir = config::cache_dir().join(game_key(game)).join(CACHE_VERSION);
    let stamp = dir.join("image.txt");
    match fs::read_to_string(&stamp) {
        Ok(was) if was == now => return Ok(()),
        Ok(_) => {
            for part in ["tex", "thumbs"] {
                match fs::remove_dir_all(dir.join(part)) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                    _ => {}
                }
            }
        }
        Err(_) => {}
    }
    fs::create_dir_all(&dir)?;
    fs::write(&stamp, now)?;
    Ok(())
}

/// The texture cache folder of a game (created if missing).
pub fn cache_dir(game: &Game) -> Result<PathBuf> {
    let d = config::cache_dir()
        .join(game_key(game))
        .join(CACHE_VERSION)
        .join("tex");
    fs::create_dir_all(&d)?;
    Ok(d)
}

/// The thumbnail folder of a game (created if missing).
pub fn thumb_dir(game: &Game) -> Result<PathBuf> {
    let d = config::cache_dir()
        .join(game_key(game))
        .join(CACHE_VERSION)
        .join("thumbs");
    fs::create_dir_all(&d)?;
    Ok(d)
}

/// Nearest-neighbour shrink so the longer side is at most `size`.
/// Returns the pixels and the new width and height.
pub fn downscale(rgba: &[u8], w: usize, h: usize, size: usize) -> (Vec<u8>, usize, usize) {
    let scale = w.max(h) as f64 / size as f64;
    if scale <= 1.0 {
        return (rgba.to_vec(), w, h);
    }
    let nw = ((w as f64 / scale) as usize).max(1);
    let nh = ((h as f64 / scale) as usize).max(1);
    let mut out = vec![0u8; nw * nh * 4];
    for y in 0..nh {
        let sy = (y as f64 * scale) as usize;
        let row = sy * w;
        for x in 0..nw {
            let i = (row + (x as f64 * scale) as usize) * 4;
            let o = (y * nw + x) * 4;
            // a short source is left as zeros rather than panicking
            if let Some(px) = rgba.get(i..i + 4) {
                out[o..o + 4].copy_from_slice(px);
            }
        }
    }
    (out, nw, nh)
}

/// The thumbnail PNG of one texture in an entry's bytes.
pub fn make_thumb_png(data: &[u8], tex: &Texture) -> Result<Vec<u8>> {
    let rgba = tex.decode_rgba(data)?;
    let (small, w, h) = downscale(&rgba, tex.width, tex.height, THUMB_SIZE);
    gx::to_png(w, h, &small)
}

/// The texture an entry's thumbnail is made from: `thumb`, or the last texture when
/// `thumb` is past the end. Errors when the entry has no textures.
pub fn thumb_texture(info: &FileInfo, thumb: usize) -> Result<&Texture> {
    let texs = info.all_textures();
    if texs.is_empty() {
        bail!("no textures");
    }
    Ok(texs[thumb.min(texs.len() - 1)].1)
}

/// Writes one entry's thumbnail to `path`.
fn make_thumb_file<S: ThumbStore>(store: &S, e: &S::Entry, path: &Path) -> Result<()> {
    let data = store.data(e)?;
    let info = store.info(e)?;
    let tex = thumb_texture(&info, e.thumb())?;
    let png = make_thumb_png(&data, tex)?;
    fs::write(path, png)?;
    Ok(())
}

/// Generates the thumbnail of every entry with textures for the store's game.
///
/// `force` remakes existing thumbnails. `progress` is called with (done, total) after
/// each entry; without it `log` gets a line every 200 entries. `stop` ends the sweep
/// early when set. Returns how many thumbnails were written.
pub fn build_all<S: ThumbStore>(
    store: &S,
    log: &mut dyn FnMut(&str),
    force: bool,
    mut progress: Option<&mut dyn FnMut(usize, usize)>,
    stop: Option<&AtomicBool>,
) -> Result<usize> {
    let out_dir = thumb_dir(store.game())?;
    let mut n = 0;
    let ents: Vec<S::Entry> = store
        .zzzz_entries()
        .into_iter()
        .filter(|e| e.ntex() > 0)
        .collect();
    let total = ents.len();
    for (i, e) in ents.iter().enumerate() {
        if stop.is_some_and(|s| s.load(Ordering::Relaxed)) {
            break;
        }
        let p = out_dir.join(format!("{}.png", e.id()));
        if p.exists() && !force {
            continue;
        }
        match make_thumb_file(store, e, &p) {
            Ok(()) => n += 1,
            Err(ex) => log(&format!("  thumb {}: {ex}", e.id())),
        }
        // keep memory flat while sweeping the archive
        store.forget_memory(e);
        if let Some(cb) = progress.as_mut() {
            cb(i + 1, total);
        } else if i % 200 == 0 {
            log(&format!("  thumbnails {i}/{total}"));
        }
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downscale_keeps_small_images() {
        let px: Vec<u8> = (0..4 * 4 * 4).map(|i| i as u8).collect();
        let (out, w, h) = downscale(&px, 4, 4, THUMB_SIZE);
        assert_eq!((w, h), (4, 4));
        assert_eq!(out, px);
    }

    #[test]
    fn downscale_fits_the_longer_side() {
        let (w, h) = (200usize, 100usize);
        let px = vec![7u8; w * h * 4];
        let (out, nw, nh) = downscale(&px, w, h, THUMB_SIZE);
        assert!(nw <= THUMB_SIZE && nh <= THUMB_SIZE);
        assert!(nw == THUMB_SIZE || nh == THUMB_SIZE);
        assert_eq!(out.len(), nw * nh * 4);
        assert!(out.iter().all(|&b| b == 7));
    }

    #[test]
    fn downscale_survives_a_short_source() {
        let (out, w, h) = downscale(&[1, 2, 3], 300, 300, THUMB_SIZE);
        assert_eq!(out.len(), w * h * 4);
    }

    #[test]
    fn game_key_is_twelve_hex_digits() {
        let g = Game::detect(None, None);
        let k = game_key(&g);
        assert_eq!(k.len(), 12);
        assert!(k.chars().all(|c| c.is_ascii_hexdigit()));
    }
}
