//! The files the game loads once, at the start, below its code modules.
//!
//! `rel_loader.c` loads these five files and then the menus or the match module, each right
//! after the last in memory. When one takes more or less room than the original, the modules
//! move. The game itself doesn't mind, because it links them wherever they are. Project
//! Rio's codes do: they are written for the addresses of the original American release.

use anyhow::Result;
use serde::Serialize;

use crate::store::Store;
use crate::text;
use crate::versions::US_KEY;

const MENU_TEXT: &str = "text/menus.dat";
const FILES: [&str; 5] = [
    "tex/menu_font_pages.dat",
    "tex/controller_button_icons.dat",
    MENU_TEXT,
    "tex/character_portraits_dotted.dat",
    "tex/text_glyph_sheets.dat",
];

/// How far the edits move the game's modules in memory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Moved {
    /// Bytes, below zero when the modules move down.
    pub total: i64,
    pub files: Vec<MovedFile>,
    /// How many letters fewer in the menu text would put the modules back, when that would.
    pub letters: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MovedFile {
    pub id: u64,
    pub path: String,
    pub bytes: i64,
}

/// The game sets memory aside in steps of 32 bytes.
fn room(size: usize) -> i64 {
    size.next_multiple_of(32) as i64
}

/// What the edits in an American game move, or None when the modules stay in place.
pub fn moved(st: &Store) -> Result<Option<Moved>> {
    if st.game.version.as_ref().is_none_or(|v| v.key != US_KEY) {
        return Ok(None);
    }
    let mut files = Vec::new();
    let mut letters = None;
    for (id, path) in &st.paths {
        if !FILES.contains(&path.as_str()) {
            continue;
        }
        let Some(e) = st.by_id(*id) else { continue };
        let Some(was) = st.original(e)? else { continue };
        let now = st.data(e)?.len();
        let bytes = room(now) - room(was.len());
        if bytes == 0 {
            continue;
        }
        if path == MENU_TEXT && bytes > 0 {
            letters = Some((now - was.len().next_multiple_of(32)).div_ceil(2));
        }
        files.push(MovedFile {
            id: *id,
            path: path.clone(),
            bytes,
        });
    }
    let total = files.iter().map(|f| f.bytes).sum();
    if total == 0 {
        return Ok(None);
    }
    Ok(Some(Moved {
        total,
        letters: letters.filter(|_| files.len() == 1),
        files,
    }))
}

/// Edited text for the entry `id`, as it is saved: the menu text is filled up to its
/// original size when it got shorter, so that it moves nothing.
pub fn keep_place(st: &Store, id: u64, new: Vec<u8>) -> Result<Vec<u8>> {
    if st.paths.get(&id).is_none_or(|p| p != MENU_TEXT) {
        return Ok(new);
    }
    let e = st.get(&id.to_string())?;
    match st.original(e)? {
        Some(was) => text::filled_to(new, &was),
        None => {
            let was = st.data(e)?;
            text::filled_to(new, &was)
        }
    }
}
