//! Store methods for text, textures, thumbnails, audio, songs, extraction and
//! the index (the matching parts of zzzzdat/store.py).

use super::{lock, Lru};
use std::sync::{Arc, Mutex};

/// Caches owned by this file.
pub(crate) struct Cache {
    /// (entry id, stream, extra key) -> WAV bytes (Python `_wav`, 8 items).
    pub(crate) wav: Mutex<Lru<(u64, i64, String), Arc<Vec<u8>>>>,
}

impl Default for Cache {
    fn default() -> Self {
        Cache {
            wav: Mutex::new(Lru::new(8)),
        }
    }
}

impl Cache {
    /// Drops cached items for the entries `drop` picks.
    pub(crate) fn forget_where(&self, drop: impl Fn(u64) -> bool) {
        lock(&self.wav).retain(|k| !drop(k.0));
    }
}
