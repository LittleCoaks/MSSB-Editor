//! Store methods for models, rigs, banks, parts, glTF/COLLADA export and
//! scenes (the matching parts of zzzzdat/store.py).

use super::{lock, Lru, Store};
use anyhow::{bail, Result};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::index::Entry;

/// Caches owned by this file.
pub(crate) struct Cache {
    /// (entry id, section, extra key) -> GLB bytes (Python `_glb`, 8 items).
    pub(crate) glb: Mutex<Lru<(u64, i64, String), Arc<Vec<u8>>>>,
}

impl Default for Cache {
    fn default() -> Self {
        Cache {
            glb: Mutex::new(Lru::new(8)),
        }
    }
}

impl Cache {
    /// Drops cached items for the entries `drop` picks.
    pub(crate) fn forget_where(&self, drop: impl Fn(u64) -> bool) {
        lock(&self.glb).retain(|k| !drop(k.0));
    }
}

impl Store {
    /// Writes every model of `e` to `dest` as `fmt` ("glb" or "dae").
    /// TODO(port): the models port fills this in.
    pub fn extract_models(&self, e: &Entry, dest: &Path, fmt: &str) -> Result<Vec<PathBuf>> {
        let _ = (e, dest, fmt);
        bail!("TODO(port): store models are not ported yet")
    }
}
