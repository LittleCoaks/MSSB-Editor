//! Port of zzzzdat/store.py: high-level access to one game's files.
//!
//! The Store owns the index entries, the archive and the caches. Reads take
//! `&self` and may run on several threads at once: the caches sit behind
//! mutexes, and a per-entry lock keeps two threads from decoding the same entry
//! twice. Changes (editing, a rebuilt index, a music install) take `&mut self`,
//! so the app keeps the Store behind an `RwLock`.
//!
//! The methods are split by area:
//! * this file: opening a game, entries, raw and decompressed bytes, FileInfo
//! * `media.rs`: text, textures, thumbnails, audio, songs, extraction, the index
//! * `models.rs`: models, rigs, banks, parts, glTF/COLLADA export, scenes

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use anyhow::{anyhow, bail, Result};
use serde_json::{Map, Value};

use crate::game::{current_game, find_archive, Archive, Game};
use crate::index::{self, index_path_for, load_index, load_meta, Entry};
use crate::layout::{self, Layout};
use crate::versions::{Version, US_KEY};
use crate::{
    aram, catalog, chars, edit, formats, lzss, modtoml, music, names, places, presets,
    project::Project, thumbs,
};

pub mod added;
pub mod media;
pub mod models;
pub mod songs;
pub mod sounds;

/// File extension for an entry kind (Python's EXT_BY_KIND).
pub fn ext_by_kind(kind: &str) -> &'static str {
    match kind {
        "hvqm4" => "h4m",
        "dsp-adpcm" => "adpcm",
        "textures" => "tex",
        "container" => "bin",
        "musyx" => "grp",
        "songs" => "arr",
        "text" => "txt",
        "anim" => "anm",
        "adgc" => "adgc",
        "geopalette" => "geo",
        "dtk-adpcm" => "adp",
        _ => "bin",
    }
}

/// Ids of the synthetic entries for the disc's streamed music.
pub const DISC_ID_BASE: u64 = 10000;
/// Ids of the entries a character clone copied.
pub const CLONE_ID_BASE: u64 = 20000;

/// Python's `safe_name`: runs of other characters become "_", trimmed, 60 chars.
pub fn safe_name(s: &str) -> String {
    let mut out = String::new();
    let mut gap = false;
    for c in s.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '+' | '-') {
            if gap {
                out.push('_');
                gap = false;
            }
            out.push(c);
        } else {
            gap = true;
        }
    }
    if gap {
        out.push('_');
    }
    out.trim_matches('_').chars().take(60).collect()
}

/// A small least-recently-used map (Python's OrderedDict with popitem(last=False)).
pub struct Lru<K, V> {
    cap: usize,
    items: VecDeque<(K, V)>,
}

impl<K: PartialEq, V: Clone> Lru<K, V> {
    pub fn new(cap: usize) -> Self {
        Lru {
            cap,
            items: VecDeque::new(),
        }
    }

    /// The value for `k`, moved to the most recent end.
    pub fn get(&mut self, k: &K) -> Option<V> {
        let i = self.items.iter().position(|(key, _)| key == k)?;
        let item = self.items.remove(i)?;
        let v = item.1.clone();
        self.items.push_back(item);
        Some(v)
    }

    pub fn put(&mut self, k: K, v: V) {
        if let Some(i) = self.items.iter().position(|(key, _)| *key == k) {
            self.items.remove(i);
        }
        self.items.push_back((k, v));
        while self.items.len() > self.cap {
            self.items.pop_front();
        }
    }

    /// Drops every item whose key matches.
    pub fn retain(&mut self, mut keep: impl FnMut(&K) -> bool) {
        self.items.retain(|(k, _)| keep(k));
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

/// Bytes cached under (entry id, number, extra key), as media.rs and models.rs keep them.
pub(crate) type BlobCache = Mutex<Lru<(u64, i64, String), Arc<Vec<u8>>>>;

/// Locks a mutex, carrying on with the data if another thread panicked.
pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Python Store, see the module docs.
/// Where the ids of `Store::as_it_was` start, past those of every entry.
const ORIGINAL: u64 = 1 << 40;

pub struct Store {
    pub game: Game,
    pub version: Option<Version>,
    /// ZZZZ.dat. `None` for a checkout that only has its assets/ files.
    pub archive: Option<Archive>,
    pub index_path: PathBuf,
    pub meta: Map<String, Value>,
    pub layout: Layout,
    pub entries: Vec<Entry>,
    /// Entry id -> position in `entries`.
    pub by_id: HashMap<u64, usize>,
    /// Entry id -> path under assets/ (names.asset_paths).
    pub paths: BTreeMap<u64, String>,
    pub project: Option<Project>,
    /// The files the decomp folder adds to the game, by entry id.
    pub added: BTreeMap<u64, crate::added::Added>,
    /// What is wrong with files in added/, each naming its file.
    pub added_problems: Vec<String>,
    clone_ids: HashSet<u64>,
    /// The slots that use another slot's model in audio memory, and which slot that is.
    pub(crate) model_of: HashMap<usize, usize>,
    /// The places the index gives the files after the ARAM chunk, which move when it grows.
    after_chunk: Vec<(u64, u64)>,
    data: Mutex<Lru<u64, Arc<Vec<u8>>>>,
    info: Mutex<HashMap<u64, Arc<formats::FileInfo>>>,
    /// The files that `as_it_was` gave out, by the ids it made up.
    originals: Mutex<HashMap<u64, Arc<Vec<u8>>>>,
    locks: Mutex<HashMap<u64, Arc<Mutex<()>>>>,
    /// Caches owned by media.rs.
    pub(crate) media: media::Cache,
    /// Caches owned by models.rs.
    pub(crate) models: models::Cache,
}

impl Store {
    /// Opens `game` (the configured game when `None`) with its index.
    /// `index_path` and `archive` override the defaults, as in Python.
    pub fn open(
        index_path: Option<PathBuf>,
        archive: Option<Archive>,
        game: Option<Game>,
    ) -> Result<Store> {
        let game = game.unwrap_or_else(current_game);
        let version = game.version.clone();
        // a decomp folder reads its assets from assets/; ZZZZ.dat is only
        // needed for the files the build leaves in it
        let archive = match archive {
            Some(a) => Some(a),
            None if !game.project() || game.archive_path().is_some() => {
                find_archive(Some(&game)).ok()
            }
            None => None,
        };
        let index_path = index_path.unwrap_or_else(|| index_path_for(version.as_ref()));
        let meta = load_meta(&index_path);
        let mut st = Store {
            game,
            version,
            archive,
            index_path,
            meta,
            layout: Layout::us(),
            entries: Vec::new(),
            by_id: HashMap::new(),
            paths: BTreeMap::new(),
            project: None,
            added: BTreeMap::new(),
            added_problems: Vec::new(),
            clone_ids: HashSet::new(),
            model_of: HashMap::new(),
            after_chunk: Vec::new(),
            data: Mutex::new(Lru::new(24)),
            info: Mutex::new(HashMap::new()),
            originals: Mutex::new(HashMap::new()),
            locks: Mutex::new(HashMap::new()),
            media: media::Cache::default(),
            models: models::Cache::default(),
        };
        st.layout = st.resolve_layout();
        layout::use_layout(&st.layout);
        st.entries = if st.index_path.exists() {
            load_index(&st.index_path)?
        } else {
            Vec::new()
        };
        thumbs::forget_old_image(&st.game)?;
        st.find_places()?;
        st.apply_overrides()?;
        let disc = st.disc_entries();
        st.entries.extend(disc);
        let runs = catalog::ref_runs(&st.entries);
        for e in st.entries.iter_mut() {
            if e.category.is_empty() {
                // an index written before categories existed
                e.category = catalog::categorise(e, None, Some(&runs));
            }
        }
        st.reindex();
        st.paths = names::asset_paths(&st.entries)?;
        if st.game.project() {
            let p = Project::new(&st.game, st.paths.clone())?;
            if st.archive.is_none() {
                // without the archive only the assets/ files can be read
                st.entries
                    .retain(|e| e.archive != "ZZZZ.dat" || p.path_of(e).is_some());
                st.reindex();
            }
            st.project = Some(p);
        }
        st.refine_kinds();
        st.refresh_added();
        Ok(st)
    }

    /// Finds the files a build put somewhere else than the original game has them.
    fn find_places(&mut self) -> Result<()> {
        let Some(size) = self.archive.as_ref().map(|a| a.size) else {
            return Ok(());
        };
        // a decomp folder's files are in assets/, and its disc is the original
        if self.game.project() || !self.layout.resolved {
            return Ok(());
        }
        let journal = edit::load_journal(&self.game)?;
        places::follow(&self.game, &mut self.entries, &self.layout, size, &journal)?;
        if !self.game.writable() {
            // an image's code is read from where the image has it
            for (module, file) in index::REL_MODULES {
                let e = self.entries.iter().find(|e| e.name == file);
                if let (Some(e), Some(rel)) = (e, self.layout.rels.get_mut(module)) {
                    *rel = (e.offset, e.disc_size, e.size);
                }
            }
        }
        Ok(())
    }

    /// Rebuilds `by_id` after `entries` changed.
    pub fn reindex(&mut self) {
        self.by_id = self
            .entries
            .iter()
            .enumerate()
            .map(|(i, e)| (e.id, i))
            .collect();
    }

    // ------------------------------------------------------------- build --

    /// This build's table addresses: the ones the index was built with when it
    /// has them, otherwise found in the DOL now.
    pub fn resolve_layout(&self) -> Layout {
        let key = self
            .version
            .as_ref()
            .map(|v| v.key.clone())
            .unwrap_or_else(|| US_KEY.to_string());
        let bare = || {
            let mut l = Layout::us();
            l.key = key.clone();
            l.resolved = false;
            l
        };
        if let Some(saved) = self.meta.get("layout").filter(|v| !v.is_null()) {
            if let Ok(l) = serde_json::from_value::<Layout>(saved.clone()) {
                if l.key == key && l.resolved {
                    return l;
                }
            }
        }
        let Some(archive) = self.archive.as_ref() else {
            return bare();
        };
        let dol = read_dol(&self.game);
        if dol.is_empty() {
            return bare();
        }
        layout::resolve(&dol, archive.size, Some(archive), &key).unwrap_or_else(|_| bare())
    }

    /// Whether this build's ZZZZ.dat has been indexed yet.
    pub fn indexed(&self) -> bool {
        self.entries.iter().any(|e| e.archive == "ZZZZ.dat")
    }

    /// The index does not describe the game in front of it (see store.py).
    pub fn index_stale(&self) -> bool {
        let was = self.meta.get("archive_size").and_then(Value::as_u64);
        if let (Some(was), Some(a)) = (was, self.archive.as_ref()) {
            if was > 0 && a.size < was {
                return true;
            }
        }
        if !self.layout.resolved {
            return false;
        }
        let saved = match self.meta.get("layout").filter(|v| !v.is_null()) {
            Some(v) => Some(v.clone()),
            None if self.index_path == index_path_for(None) => {
                serde_json::to_value(Layout::us()).ok()
            }
            None => None,
        };
        match saved {
            Some(s) => {
                s.get("subfiles_va").and_then(Value::as_u64) != Some(self.layout.subfiles_va)
            }
            None => false,
        }
    }

    /// The disc id Dolphin names this build's texture folder after.
    pub fn dolphin_id(&self) -> String {
        // a decomp folder's ISO can be built with an ID of its own
        let own = self
            .game
            .project_root()
            .map(|r| modtoml::read(r, self.game.release.key));
        if let Some(Ok(Some(h))) = own {
            return h.game_id;
        }
        self.version
            .as_ref()
            .map(|v| v.game_id.clone())
            .unwrap_or_else(|| "GYQE01".to_string())
    }

    fn lock_for(&self, id: u64) -> Arc<Mutex<()>> {
        lock(&self.locks).entry(id).or_default().clone()
    }

    /// Re-reads the dump's .adp files (after a music install or restore).
    pub fn refresh_disc_entries(&mut self) {
        self.entries.retain(|e| e.archive != "disc");
        let disc = self.disc_entries();
        self.entries.extend(disc);
        // the new entries need their category, as at open (Python forgot this,
        // so its music lost "music" after the Music page was opened)
        let runs = catalog::ref_runs(&self.entries);
        for e in self.entries.iter_mut().filter(|e| e.archive == "disc") {
            e.category = catalog::categorise(e, None, Some(&runs));
        }
        self.reindex();
        lock(&self.data).retain(|k| *k < DISC_ID_BASE);
        lock(&self.info).retain(|k, _| *k < DISC_ID_BASE);
        self.media.forget_where(|id| id >= DISC_ID_BASE);
    }

    /// Entries the editor moved, and cloned character slots (see clone.rs).
    pub fn apply_overrides(&mut self) -> Result<()> {
        let ov = edit::load_overrides(&self.game)?;
        // clones are recorded by where the source's files were before any change
        let entries = self.entries.iter().enumerate();
        let stock: HashMap<u64, usize> = entries
            .filter(|(_, e)| e.archive == "ZZZZ.dat")
            .map(|(i, e)| (e.offset, i))
            .collect();
        self.move_changed(&ov);
        self.after_chunk = {
            let end = self.layout.aram_chunk;
            let near = end..end + (16 << 20);
            let mut v: Vec<(u64, u64)> = stock
                .iter()
                .map(|(o, i)| (self.entries[*i].id, *o))
                .collect();
            v.retain(|(_, o)| near.contains(o));
            v
        };
        self.follow_chunk()?;
        self.clone_ids.clear();
        self.model_of.clear();
        self.apply_clones(&stock)?;
        // a clone's own files can be changed as well
        self.move_changed(&ov);
        Ok(())
    }

    /// Finds the files after the ARAM chunk again: they are elsewhere while it is grown.
    pub fn follow_chunk(&mut self) -> Result<()> {
        if self.game.project() {
            return Ok(());
        }
        let journal = edit::load_journal(&self.game)?;
        let chunk = aram::journal_record(&journal);
        for (id, stock) in &self.after_chunk {
            let own = journal
                .get(&id.to_string())
                .and_then(|v| v.get("current")?.get("offset")?.as_u64());
            let moved = aram::moved_offset(chunk, *stock).unwrap_or(*stock);
            if let Some(e) = self.entries.iter_mut().find(|e| e.id == *id) {
                e.offset = own.unwrap_or(moved);
            }
        }
        Ok(())
    }

    fn move_changed(&mut self, ov: &Map<String, Value>) {
        for e in self.entries.iter_mut() {
            if let Some(cur) = ov.get(&e.id.to_string()).filter(|v| v.is_object()) {
                let num = |k: &str| cur.get(k).and_then(Value::as_u64);
                if let (Some(o), Some(d), Some(s)) = (num("offset"), num("disc_size"), num("size"))
                {
                    e.offset = o;
                    e.disc_size = d;
                    e.size = s;
                }
            }
        }
    }

    /// Kinds an older index did not know: the character stat file.
    pub fn refine_kinds(&mut self) {
        let ids: Vec<usize> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                e.kind == "unknown" && e.size as usize == presets::SIZE && e.archive == "ZZZZ.dat"
            })
            .map(|(i, _)| i)
            .collect();
        for i in ids {
            let roster = self
                .data(&self.entries[i])
                .map(|d| presets::is_roster(&d))
                .unwrap_or(false);
            if roster {
                self.entries[i].kind = "roster".to_string();
            }
        }
    }

    /// Reflects cloned slots in the index (see store.py apply_clones).
    fn apply_clones(&mut self, stock: &HashMap<u64, usize>) -> Result<()> {
        let journal = edit::load_journal(&self.game)?;
        let Some(clones) = journal.get("_clones").and_then(Value::as_object) else {
            return Ok(());
        };
        if clones.is_empty() {
            return Ok(());
        }
        let mut by_off: HashMap<u64, usize> = HashMap::new();
        for (i, e) in self.entries.iter().enumerate() {
            if e.archive == "ZZZZ.dat" {
                by_off.insert(e.offset, i);
            }
        }
        by_off.extend(stock);
        let mut by_ref: HashMap<String, usize> = HashMap::new();
        for (i, e) in self.entries.iter().enumerate() {
            for r in &e.refs {
                by_ref.insert(r.split(' ').next().unwrap_or("").to_string(), i);
            }
        }
        let num = |x: &Value, k: &str| x.get(k).and_then(Value::as_u64).unwrap_or(0);
        let list = |rec: &Value, k: &str| -> Vec<Value> {
            rec.get(k)
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        };
        let mut new_entries = Vec::new();
        for (tgt, rec) in clones {
            let tgt: u64 = tgt
                .parse()
                .map_err(|_| anyhow!("clone journal key {tgt:?}"))?;
            // a clone that didn't get a model of its own there
            let own = crate::clone::slot_vas(tgt as usize)
                .is_some_and(|t| rec["backup"].get(format!("{:#x}", t.body)).is_some());
            if let Some(source) = rec.get("source").and_then(Value::as_u64).filter(|_| !own) {
                self.model_of.insert(tgt as usize, source as usize);
            }
            let copied = list(rec, "copied");
            let shared = list(rec, "shared");
            for x in copied.iter().chain(shared.iter()) {
                let r = ref_of(x)?;
                let key = r.split(' ').next().unwrap_or("").to_string();
                if let Some(&i) = by_ref.get(&key) {
                    self.entries[i]
                        .refs
                        .retain(|r| r.split(' ').next() != Some(key.as_str()));
                }
            }
            for x in &shared {
                if let Some(&i) = by_off.get(&num(x, "src")) {
                    let r = ref_of(x)?;
                    self.entries[i].refs.push(r);
                }
            }
            for (n, x) in copied.iter().enumerate() {
                let mut e = match by_off.get(&num(x, "src")) {
                    Some(&i) => self.entries[i].clone(),
                    None => Entry::new(
                        0,
                        num(x, "offset"),
                        num(x, "disc_size"),
                        num(x, "size"),
                        4,
                        11,
                        4,
                    ),
                };
                e.id = CLONE_ID_BASE + tgt * 64 + n as u64;
                e.offset = num(x, "offset");
                e.disc_size = num(x, "disc_size");
                e.size = num(x, "size");
                e.refs = vec![ref_of(x)?];
                e.name = format!("{:08x}", e.offset);
                self.clone_ids.insert(e.id);
                new_entries.push(e);
            }
            for x in list(rec, "inplace") {
                let va = hex_field(&x, "va")?;
                let Some(&i) = by_ref.get(&format!("dol:.data:{va:#x}")) else {
                    continue;
                };
                if let Some(&s) = by_off.get(&num(&x, "src")) {
                    let src = self.entries[s].clone();
                    let e = &mut self.entries[i];
                    e.kind = src.kind;
                    e.ntex = src.ntex;
                    e.nsec = src.nsec;
                    e.naud = src.naud;
                    e.label = src.label;
                    e.names = src.names;
                    e.thumb = src.thumb;
                }
                let e = &mut self.entries[i];
                e.disc_size = num(&x, "disc_size");
                e.size = num(&x, "size");
                self.clone_ids.insert(e.id);
            }
        }
        self.entries.extend(new_entries);
        Ok(())
    }

    /// Ids of entries that differ from the original game.
    pub fn modified_ids(&self) -> Result<Vec<u64>> {
        if let Some(p) = &self.project {
            return p.modified_ids();
        }
        let mut out: Vec<u64> = edit::load_overrides(&self.game)?
            .keys()
            .filter_map(|k| k.parse().ok())
            // a journal from an older version can name files of a clone that is gone
            .filter(|id| self.by_id(*id).is_some())
            .collect();
        let new = |id: &&u64| !out.contains(id);
        let mut clones: Vec<u64> = self.clone_ids.iter().filter(new).copied().collect();
        clones.sort_unstable();
        out.extend(clones);
        out.extend(self.changed_music()?);
        Ok(out)
    }

    /// Whether anything in the game is different from the original.
    pub fn changed(&self) -> Result<bool> {
        Ok(!self.modified_ids()?.is_empty()
            || !crate::foldiso::custom_music(&self.game).is_empty()
            || !crate::values::Values::open(&self.game, &self.layout)?
                .modified()
                .is_empty())
    }

    /// The disc's music files that were replaced in an extracted game.
    fn changed_music(&self) -> Result<Vec<u64>> {
        let Some(root) = self.game.files_dir.as_deref() else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        for e in self.entries.iter().filter(|e| e.archive == "disc") {
            let name = e.name.rsplit('/').next().unwrap_or("");
            if music::changed(root, name)? {
                out.push(e.id);
            }
        }
        Ok(out)
    }

    /// The files a clone gave to a slot: copies, and stock files it wrote over.
    pub fn clone_ids(&self) -> Vec<u64> {
        self.clone_ids.iter().copied().collect()
    }

    /// The files changed by an edit of their own, not only by a clone.
    pub fn edited_ids(&self) -> Result<Vec<u64>> {
        let ids = self.modified_ids()?;
        if self.project.is_some() {
            return Ok(ids);
        }
        let ov = edit::load_overrides(&self.game)?;
        Ok(ids
            .into_iter()
            .filter(|id| {
                (DISC_ID_BASE..CLONE_ID_BASE).contains(id) || ov.contains_key(&id.to_string())
            })
            .collect())
    }

    /// Drops cached data, info, thumbnails and media for an entry after it changed on disk.
    pub fn forget(&self, id: u64) {
        lock(&self.data).retain(|k| *k != id);
        lock(&self.info).remove(&id);
        if let Ok(dir) = thumbs::cache_dir(&self.game) {
            if let Ok(rd) = std::fs::read_dir(&dir) {
                let prefix = format!("{id}_");
                for p in rd.flatten() {
                    let name = p.file_name().to_string_lossy().into_owned();
                    if name.starts_with(&prefix) && name.ends_with(".png") {
                        let _ = std::fs::remove_file(p.path());
                    }
                }
            }
        }
        if let Ok(dir) = thumbs::thumb_dir(&self.game) {
            let _ = std::fs::remove_file(dir.join(format!("{id}.png")));
        }
        self.media.forget_where(|k| k == id);
        self.models.forget_all();
    }

    /// The streamed .adp music files on the disc, as synthetic entries (archive "disc").
    pub fn disc_entries(&self) -> Vec<Entry> {
        let files = self.game.list_files("snd/").unwrap_or_default();
        // An entry goes by its number, so a file that was added takes none of the disc's own:
        // originals kept beside the music don't count, and custom tracks come last.
        let own = |p: &str| {
            !p.rsplit('/')
                .next()
                .is_some_and(|n| n.starts_with("custom_"))
        };
        let mut files: Vec<_> = files
            .iter()
            .filter(|(p, _)| !p.split('/').any(|d| d == music::tracks::BACKUP_DIRNAME))
            .collect();
        files.sort_by_key(|(p, _)| !own(p));
        files
            .into_iter()
            .enumerate()
            .filter(|(_, (path, _))| path.ends_with(".adp"))
            .map(|(i, (path, &size))| {
                let mut e = Entry::new(DISC_ID_BASE + i as u64, 0, size, size, 0, 0, 0);
                e.name = path.clone();
                e.refs = vec![format!("disc:{path}")];
                e.archive = "disc".to_string();
                e.kind = "dtk-adpcm".to_string();
                e.label = path.rsplit('/').next().unwrap_or(path).to_string();
                e.naud = 1;
                e
            })
            .collect()
    }

    // ------------------------------------------------------------ lookup --

    /// An entry by id, or by name (hex offset with or without 0x and zeros).
    pub fn get(&self, id_or_name: &str) -> Result<&Entry> {
        if !id_or_name.is_empty() && id_or_name.bytes().all(|b| b.is_ascii_digit()) {
            if let Some(e) = id_or_name.parse().ok().and_then(|id| self.by_id(id)) {
                return Ok(e);
            }
        }
        // Python: str.lower().lstrip("0x").zfill(8) (lstrip drops any leading 0s and xs)
        let low = id_or_name.to_lowercase();
        let stripped = low.trim_start_matches(['0', 'x']);
        let padded = format!("{stripped:0>8}");
        self.entries
            .iter()
            .find(|e| e.name == id_or_name || e.name == padded)
            .ok_or_else(|| anyhow!("no entry {id_or_name:?}"))
    }

    pub fn by_id(&self, id: u64) -> Option<&Entry> {
        self.by_id.get(&id).map(|&i| &self.entries[i])
    }

    pub fn zzzz_entries(&self) -> Vec<&Entry> {
        self.entries
            .iter()
            .filter(|e| e.archive == "ZZZZ.dat")
            .collect()
    }

    // -------------------------------------------------------------- bytes --

    /// How many bytes a file unpacks to as it is now. In a decomp folder the entry has the
    /// size on the disc, and a changed file under assets/ can have another.
    pub fn size_now(&self, e: &Entry) -> Result<usize> {
        match &self.project {
            Some(p) if p.path_of(e).is_some() => {
                Ok(std::fs::metadata(p.file_of(e)?)?.len() as usize)
            }
            _ => Ok(e.size as usize),
        }
    }

    /// An entry's bytes as stored (compressed when the entry is).
    pub fn raw(&self, e: &Entry) -> Result<Vec<u8>> {
        if e.archive == "disc" {
            return self
                .game
                .read_file(&e.name)
                .ok_or_else(|| anyhow!("{} is not in the game", e.name));
        }
        if let Some(a) = self.added.get(&e.id) {
            return self.added_data(a);
        }
        if e.archive != "ZZZZ.dat" {
            let (p, off, _) = self
                .game
                .file(&e.archive)
                .ok_or_else(|| anyhow!("{} is not in the game", e.archive))?;
            let size = places::code_size(&self.game, e).filter(|_| self.game.writable());
            return read_range(&p, off + e.offset, size.unwrap_or(e.disc_size));
        }
        if let Some(p) = &self.project {
            if p.path_of(e).is_some() {
                return Ok(std::fs::read(p.file_of(e)?)?);
            }
        }
        let Some(a) = &self.archive else {
            bail!(
                "ZZZZ.dat isn't readable here, and this file isn't in the decomp folder's assets/"
            );
        };
        a.read(e.offset, e.disc_size)
    }

    /// Decompressed contents (cached for the last few files).
    pub fn data(&self, e: &Entry) -> Result<Arc<Vec<u8>>> {
        if e.id >= ORIGINAL {
            let d = lock(&self.originals).get(&e.id).cloned();
            return d.ok_or_else(|| anyhow!("entry {} has no original", e.id - ORIGINAL));
        }
        if let Some(d) = lock(&self.data).get(&e.id) {
            return Ok(d);
        }
        let lk = self.lock_for(e.id);
        let _held = lock(&lk);
        if let Some(d) = lock(&self.data).get(&e.id) {
            return Ok(d);
        }
        let raw = self.raw(e)?;
        let from_assets = self
            .project
            .as_ref()
            .is_some_and(|p| p.path_of(e).is_some());
        let out = if from_assets {
            raw // assets/ files are already decompressed
        } else if e.compressed() {
            // decompress_ex, as Python's decompress: short data comes back short
            let size = e.size as usize;
            lzss::decompress_ex(
                &raw,
                e.lookback_bits,
                e.repeat_bits,
                Some(size),
                size,
                false,
            )?
            .0
        } else {
            let mut raw = raw;
            raw.truncate(e.size as usize);
            raw
        };
        let out = Arc::new(out);
        if out.len() <= 32 << 20 {
            lock(&self.data).put(e.id, out.clone());
        }
        Ok(out)
    }

    /// What the entry holds (cached).
    pub fn info(&self, e: &Entry) -> Result<Arc<formats::FileInfo>> {
        if let Some(fi) = lock(&self.info).get(&e.id) {
            return Ok(fi.clone());
        }
        let fi = Arc::new(if e.archive == "disc" || self.added_is_stream(e.id) {
            formats::dtk_info(e.size as usize)
        } else {
            formats::identify(&self.data(e)?)?
        });
        lock(&self.info).insert(e.id, fi.clone());
        Ok(fi)
    }

    /// An entry that reads as the file did before its first change: `e` itself when there was
    /// none.
    pub fn as_it_was(&self, e: &Entry) -> Result<Entry> {
        let mut out = e.clone();
        let id = ORIGINAL + e.id;
        if !lock(&self.originals).contains_key(&id) {
            let Some(data) = self.original(e)? else {
                return Ok(out);
            };
            lock(&self.originals).insert(id, Arc::new(data));
        }
        out.id = id;
        Ok(out)
    }

    /// Drops an entry's decompressed bytes from memory (thumbs build_all uses this).
    pub fn forget_memory(&self, id: u64) {
        lock(&self.data).retain(|k| *k != id);
        lock(&self.info).remove(&id);
    }
}

/// main.dol's bytes, from the game folder or out of the image (descriptors.read_dol).
pub fn read_dol(game: &Game) -> Vec<u8> {
    let dol = match (game.dol_path(), &game.iso) {
        (Some(p), _) => index::load_dol(&p),
        (None, Some(iso)) => index::load_dol_from_image(iso),
        (None, None) => return Vec::new(),
    };
    dol.map(|b| b.data).unwrap_or_default()
}

fn read_range(p: &std::path::Path, at: u64, len: u64) -> Result<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(p)?;
    f.seek(SeekFrom::Start(at))?;
    let mut buf = Vec::with_capacity(len as usize);
    f.take(len).read_to_end(&mut buf)?;
    Ok(buf)
}

fn hex_field(x: &Value, k: &str) -> Result<u64> {
    let s = x
        .get(k)
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("clone journal record has no {k}"))?;
    let t = s.trim_start_matches("0x").trim_start_matches("0X");
    u64::from_str_radix(t, 16).map_err(|_| anyhow!("clone journal {k} {s:?} is not hex"))
}

/// The index's reference string for a clone record (Python: x["ref"] or clone._ref(va)).
fn ref_of(x: &Value) -> Result<String> {
    if let Some(r) = x.get("ref").and_then(Value::as_str) {
        return Ok(r.to_string());
    }
    let va = hex_field(x, "va")?;
    let sub = chars::subfiles_va();
    let span = (chars::SLOTS * chars::TRACKS * 16) as u64;
    let (base, sym) = if sub <= va && va < sub + span {
        (sub, "CharacterFiles")
    } else {
        (chars::master_va(), "AramCharacterFiles")
    };
    let off = va.wrapping_sub(base);
    let mut s = format!("dol:.data:{va:#x} {sym}");
    if off != 0 {
        s.push_str(&format!("+{off:#x}"));
    }
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_name_matches_python() {
        assert_eq!(safe_name("Mario (home)/bat.png"), "Mario_home_bat.png");
        assert_eq!(safe_name("__a__"), "a");
        assert_eq!(safe_name("a b  c"), "a_b_c");
        assert_eq!(safe_name(&"x".repeat(80)).len(), 60);
    }

    #[test]
    fn lru_drops_the_oldest() {
        let mut l = Lru::new(2);
        l.put(1, "a");
        l.put(2, "b");
        assert_eq!(l.get(&1), Some("a"));
        l.put(3, "c");
        assert_eq!(l.get(&2), None);
        assert_eq!(l.len(), 2);
    }

    #[test]
    fn clone_refs_name_the_table() {
        let _g = layout::test_lock();
        let va = chars::subfiles_va() + 0x20;
        let x = serde_json::json!({ "va": format!("{va:#x}") });
        assert_eq!(
            ref_of(&x).unwrap(),
            format!("dol:.data:{va:#x} CharacterFiles+0x20")
        );
    }
}
