//! Port of zzzzdat/project.py: editing a decomp folder, where edits are files in its assets/ folder.
//!
//! A decomp folder (the decomp's C source, rebuilt into an ISO) extracts the game's
//! data from the user's disc into `assets/` (`assets_<ID>/` for another release): the files of ZZZZ.dat decompressed
//! under mssb-dtk's names (`stadium/mario_stadium.dat`), and the disc's other
//! files. Its build packs whatever differs from the original back into ZZZZ.dat
//! and rewrites the records that point at it. So in a checkout the editor never
//! touches an archive or an executable: replacing a file writes the new
//! contents to `assets/<path>`, and that is the whole edit. The next
//! build puts it in the ISO.
//!
//! What the original is comes from the folder itself: `orig/<ID>/assets.sha1`
//! holds the SHA-1 of every extracted file as it came off the disc. A file whose
//! hash differs is modified. Before the first replacement of an untouched file
//! the editor copies it to `orig/<ID>/editor_backup/` (ignored by git, like
//! the rest of orig/), which is what *Restore* puts back.
//!
//! `editor_for` takes the game and the entry-id-to-path map (`names::asset_paths`
//! of the index) where Python took the store: the project it returns needs the
//! map, and the disc editor needs nothing else.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::UNIX_EPOCH;

use anyhow::{Context, Result};
use serde::Serialize;
use sha1::{Digest, Sha1};

use crate::assetlist::{self, ListedFile};
use crate::edit::{Editor, ReplaceResult};
use crate::game::Game;
use crate::index::Entry;
use crate::{aram, decomp, lzss};

/// The folder under `orig/<build>/` that holds the original copies.
pub const BACKUP_DIRNAME: &str = "editor_backup";
/// The game DMAs from ZZZZ.dat in 32-byte units; the build pads packed files so.
const ALIGN: u64 = 32;
const SAVED_NOTE: &str = "Saved to the decomp folder. Build puts it in the ISO.";

/// What Python raises as `ProjectError`: a message for the user. It is an `EditError` in Python too.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectError(pub String);

impl std::fmt::Display for ProjectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ProjectError {}

fn project_error<T>(msg: impl Into<String>) -> Result<T> {
    Err(ProjectError(msg.into()).into())
}

fn not_an_asset() -> anyhow::Error {
    ProjectError(
        "this file isn't one of the decomp folder's assets: nothing in the game's code loads it by a record, \
         so the build leaves it inside ZZZZ.dat"
            .to_string(),
    )
    .into()
}

/// Hex digits of a SHA-1 digest.
fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// `(size, mtime in ns, sha1)` per path: files are hashed again only when they change.
type HashCache = HashMap<PathBuf, (u64, u128, String)>;

static HASH_CACHE: LazyLock<Mutex<HashCache>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn sha1_file(p: &Path) -> Result<String> {
    let st = fs::metadata(p).with_context(|| format!("reading {}", p.display()))?;
    let size = st.len();
    let mtime = st
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    {
        let cache = HASH_CACHE.lock().unwrap_or_else(|p| p.into_inner());
        if let Some((s, m, h)) = cache.get(p) {
            if *s == size && *m == mtime {
                return Ok(h.clone());
            }
        }
    }
    let data = fs::read(p).with_context(|| format!("reading {}", p.display()))?;
    let h = hex(&Sha1::digest(&data));
    HASH_CACHE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(p.to_path_buf(), (size, mtime, h.clone()));
    Ok(h)
}

/// `path` relative to a folder with the file's name changed to `<name>.tmp`.
fn tmp_beside(dst: &Path) -> PathBuf {
    let mut name = dst.file_name().unwrap_or_default().to_os_string();
    name.push(".tmp");
    dst.with_file_name(name)
}

/// What `Project::replace` returns. Field order is the order Python's dict has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProjectReplace {
    pub ok: bool,
    pub path: String,
    pub size: u64,
    pub note: String,
    /// The other files that changed with it, besides its copies.
    pub also: Vec<String>,
}

/// A decomp folder, opened for editing.
pub struct Project {
    pub root: PathBuf,
    pub assets: PathBuf,
    /// The assets folder's name.
    pub folder: String,
    pub orig: PathBuf,
    pub backup_dir: PathBuf,
    pub paths: BTreeMap<u64, String>,
    /// path -> SHA-1 of the file as it was extracted.
    pub original: BTreeMap<String, String>,
    /// path -> the checkout's own list entry (the build packs by it).
    pub slots: BTreeMap<String, ListedFile>,
}

impl Project {
    /// Opens the checkout `game` describes. `paths` maps entry ids to paths under assets/.
    pub fn new(game: &Game, paths: BTreeMap<u64, String>) -> Result<Project> {
        let root = match game.project_root() {
            Some(r) if game.project() => r.to_path_buf(),
            _ => return project_error("not a decomp folder"),
        };
        let release = game.release;
        let folder = decomp::assets_dir(release);
        let assets = root.join(&folder);
        let orig = root.join("orig").join(release.key);
        let backup_dir = orig.join(BACKUP_DIRNAME);
        let original = load_hashes(&orig.join("assets.sha1"))?;
        // the checkout's own list: it is what its build packs by
        let own = root.join("config").join(release.key).join("assets.txt");
        let text =
            fs::read_to_string(&own).with_context(|| format!("reading {}", own.display()))?;
        let slots = assetlist::parse(&text)?
            .into_iter()
            .map(|f| (f.path.clone(), f))
            .collect();
        Ok(Project {
            root,
            assets,
            folder,
            orig,
            backup_dir,
            paths,
            original,
            slots,
        })
    }

    // ------------------------------------------------------------ lookup --

    /// The entry's file under assets/, or `None` if the folder doesn't extract it.
    pub fn path_of(&self, e: &Entry) -> Option<String> {
        let p = self.paths.get(&e.id)?;
        self.original.contains_key(p).then(|| p.clone())
    }

    /// The entry's file under assets/. An error when the folder doesn't extract it.
    pub fn file_of(&self, e: &Entry) -> Result<PathBuf> {
        match self.path_of(e) {
            Some(p) => Ok(self.assets.join(p)),
            None => Err(not_an_asset()),
        }
    }

    fn is_changed(&self, path: &str) -> Result<bool> {
        let f = self.assets.join(path);
        let Some(sha) = self.original.get(path) else {
            return Ok(true);
        };
        Ok(!f.exists() || sha1_file(&f)? != *sha)
    }

    /// True when the entry's file differs from the extracted original.
    pub fn is_modified(&self, e: &Entry) -> Result<bool> {
        match self.path_of(e) {
            Some(p) => self.is_changed(&p),
            None => Ok(false),
        }
    }

    /// The ids of the entries whose files differ from the original, sorted.
    pub fn modified_ids(&self) -> Result<Vec<u64>> {
        let mut out = Vec::new();
        for (id, p) in &self.paths {
            if self.original.contains_key(p) && self.is_changed(p)? {
                out.push(*id);
            }
        }
        Ok(out)
    }

    // ------------------------------------------------------------- edits --

    /// Writes `data` as the entry's file under assets/ (atomically, via a temp file).
    pub fn replace(&self, e: &mut Entry, data: &[u8]) -> Result<ProjectReplace> {
        let Some(path) = self.path_of(e) else {
            return Err(not_an_asset());
        };
        if data.is_empty() {
            return project_error("the new file is empty");
        }
        let dst = self.assets.join(&path);
        self.check_fits(e, &path, data)?;
        self.backup(&path, &dst)?;
        let tmp = tmp_beside(&dst);
        fs::write(&tmp, data)?;
        fs::rename(&tmp, &dst)?;
        e.size = data.len() as u64;
        Ok(ProjectReplace {
            ok: true,
            path: format!("{}/{path}", self.folder),
            size: data.len() as u64,
            note: SAVED_NOTE.to_string(),
            also: Vec::new(),
        })
    }

    /// Puts the original copy of the entry's file back.
    pub fn restore(&self, e: &mut Entry) -> Result<()> {
        let Some(path) = self.path_of(e) else {
            return Err(not_an_asset());
        };
        let dst = self.assets.join(&path);
        let b = self.backup_dir.join(&path);
        let kept = match self.original.get(&path) {
            Some(sha) => b.exists() && sha1_file(&b)? == *sha,
            None => false,
        };
        if !kept {
            return project_error(format!(
                "no original copy of {path} was kept. Delete {}/{path} and extract \
                 your disc image into the decomp folder again",
                self.folder
            ));
        }
        let tmp = tmp_beside(&dst);
        // written, not copied: a copy keeps the old date, and a build may go by dates
        fs::write(&tmp, fs::read(&b)?)?;
        fs::rename(&tmp, &dst)?;
        e.size = fs::metadata(&dst)?.len();
        Ok(())
    }

    /// The entry's file as extracted, or `None` when it wasn't changed.
    pub fn original(&self, e: &Entry) -> Result<Option<Vec<u8>>> {
        let Some(path) = self.path_of(e).filter(|p| self.original.contains_key(p)) else {
            return Ok(None);
        };
        if !self.is_changed(&path)? {
            return Ok(None);
        }
        let b = self.backup_dir.join(&path);
        if !b.exists() || sha1_file(&b)? != self.original[&path] {
            return project_error(format!("no original copy of {path} was kept"));
        }
        Ok(Some(fs::read(&b)?))
    }

    /// Keeps the original before the first change (only if it still is the original).
    fn backup(&self, path: &str, dst: &Path) -> Result<()> {
        let b = self.backup_dir.join(path);
        let Some(sha) = self.original.get(path) else {
            return Ok(());
        };
        // a copy that isn't the original was cut short, so it is made again
        let kept = b.exists() && sha1_file(&b)? == *sha;
        if kept || !dst.exists() || sha1_file(dst)? != *sha {
            return Ok(());
        }
        if let Some(parent) = b.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(dst, &b)?;
        Ok(())
    }

    /// Files that outgrow their places in the ARAM chunk go after its end, where the
    /// folder's build has room for so many; say so now rather than at the build.
    fn check_fits(&self, e: &Entry, path: &str, data: &[u8]) -> Result<()> {
        let Some(f) = self.slots.get(path) else {
            return Ok(());
        };
        if !f.rel {
            return Ok(());
        }
        let packed_len = if e.compressed() {
            lzss::compress_lazy(data, e.lookback_bits, e.repeat_bits, ALIGN as usize).len()
        } else {
            data.len()
        } as u64;
        if packed_len.div_ceil(ALIGN) * ALIGN <= f.slot {
            return Ok(());
        }
        // past the chunk's end, with the others that outgrew their places
        let mut past = Vec::new();
        for (p, f) in &self.slots {
            if p == path || !f.rel || !self.original.contains_key(p) || !self.is_changed(p)? {
                continue;
            }
            let data = fs::read(self.assets.join(p))?;
            let len = if f.lookback != 0 {
                lzss::compress_lazy(&data, f.lookback, f.repeat, ALIGN as usize).len()
            } else {
                data.len()
            } as u64;
            if len.div_ceil(ALIGN) * ALIGN > f.slot {
                if let Some(at) = aram::free_place(&past, len) {
                    past.push((at, len));
                }
            }
        }
        if aram::free_place(&past, packed_len).is_none() {
            return project_error(format!("{path}: {}", aram::no_room(packed_len)));
        }
        Ok(())
    }
}

/// The SHA-1 of every file in `orig/<build>/assets.sha1`: `{path: sha}`.
fn load_hashes(p: &Path) -> Result<BTreeMap<String, String>> {
    let text = fs::read_to_string(p).with_context(|| format!("reading {}", p.display()))?;
    let mut out = BTreeMap::new();
    for line in text.lines() {
        if let Some((sha, path)) = line.split_once(' ') {
            if !path.is_empty() {
                out.insert(path.to_string(), sha.to_string());
            }
        }
    }
    Ok(out)
}

/// What `editor_for` returns: the checkout's project, or the disc editor.
pub enum Editing {
    Project(Box<Project>),
    Disc(Box<Editor>),
}

/// The result of `Editing::replace`: the checkout's note, or the disc editor's offsets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Replaced {
    Project(ProjectReplace),
    Disc(ReplaceResult),
}

impl Replaced {
    /// Names the other files that changed with it.
    pub fn with(mut self, files: Vec<String>) -> Replaced {
        match &mut self {
            Replaced::Project(p) => p.also = files,
            Replaced::Disc(d) => d.also = files,
        }
        self
    }
}

impl Editing {
    /// Replaces the entry's data through whichever editor this is.
    pub fn replace(&mut self, e: &mut Entry, data: &[u8]) -> Result<Replaced> {
        match self {
            Editing::Project(p) => Ok(Replaced::Project(p.replace(e, data)?)),
            Editing::Disc(d) => Ok(Replaced::Disc(d.replace(e, data)?)),
        }
    }

    /// The entry's file before the first change, or `None` when it wasn't changed.
    pub fn original(&self, e: &Entry) -> Result<Option<Vec<u8>>> {
        match self {
            Editing::Project(p) => p.original(e),
            Editing::Disc(d) => d.original(e),
        }
    }

    /// Restores the entry through whichever editor this is.
    pub fn restore(&mut self, e: &mut Entry) -> Result<()> {
        match self {
            Editing::Project(p) => p.restore(e),
            Editing::Disc(d) => d.restore(e),
        }
    }
}

/// What replaces and restores files: the project in a checkout, else the disc editor
/// that patches ZZZZ.dat and the executables. `paths` is the id-to-path map of the index
/// (`names::asset_paths`); the disc editor does not use it.
pub fn editor_for(game: &Game, paths: BTreeMap<u64, String>) -> Result<Editing> {
    if game.project() {
        return Ok(Editing::Project(Box::new(Project::new(game, paths)?)));
    }
    Ok(Editing::Disc(Box::new(Editor::new(game)?)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::{Game, GAME_ID};
    use std::path::PathBuf;

    const STADIUM: &[u8] = b"stadiumstadiumstadiumstadiumstadiumstadiumstadiumstadium";
    const MODEL: &[u8] = b"modelmodelmodelmodelmodelmodelmodelmodelmodelmodelmodelmodel";

    fn sha(b: &[u8]) -> String {
        hex(&Sha1::digest(b))
    }

    /// A scratch checkout (build.py, config, orig with the hashes, and the assets) under the temp dir.
    fn checkout(name: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("mssb-project-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("config").join(GAME_ID)).unwrap();
        fs::write(root.join("build.py"), "").unwrap();
        // path offset disc_size flags_size lookback repeat slot rel
        fs::write(
            root.join("config").join(GAME_ID).join("assets.txt"),
            "stadium/a.dat 1000 400 400 0 0 800 0\naram/char/b.dat 2000 80 80 0 0 80 1\n",
        )
        .unwrap();
        let orig = root.join("orig").join(GAME_ID);
        fs::create_dir_all(orig.join("sys")).unwrap();
        let mut boot = b"GYQE01".to_vec();
        boot.resize(0x440, 0);
        fs::write(orig.join("sys").join("boot.bin"), boot).unwrap();
        fs::write(
            orig.join("assets.sha1"),
            format!(
                "{} stadium/a.dat\n{} aram/char/b.dat\n",
                sha(STADIUM),
                sha(MODEL)
            ),
        )
        .unwrap();
        for (path, data) in [("stadium/a.dat", STADIUM), ("aram/char/b.dat", MODEL)] {
            let p = root.join("assets").join(path);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, data).unwrap();
        }
        root
    }

    fn entries() -> (Entry, Entry, Entry) {
        (
            Entry::new(1, 0x1000, STADIUM.len() as u64, 0x400, 0, 0, 0),
            Entry::new(2, 0x2000, MODEL.len() as u64, 0x80, 0, 0, 0),
            Entry::new(3, 0x3000, 0x10, 0x10, 0, 0, 0),
        )
    }

    fn paths(pairs: &[(u64, &str)]) -> BTreeMap<u64, String> {
        pairs.iter().map(|(i, p)| (*i, p.to_string())).collect()
    }

    #[test]
    fn a_checkout_is_a_project() {
        let root = checkout("is-project");
        let g = Game::detect(Some(&root), None);
        assert!(g.project() && g.ok() && g.writable());
        assert_eq!(g.version.as_ref().map(|v| v.key.as_str()), Some("GYQE01"));
        assert_eq!(g.files_dir.as_deref(), Some(root.join("assets").as_path()));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_checkout_without_assets_says_how_to_extract() {
        let root = checkout("no-hashes");
        fs::remove_file(root.join("orig").join(GAME_ID).join("assets.sha1")).unwrap();
        assert!(Game::detect(Some(&root), None)
            .problem
            .contains("build.py --disc"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn replace_and_restore() {
        let root = checkout("replace");
        let g = Game::detect(Some(&root), None);
        let (mut a, _b, mut c) = entries();
        let proj = Project::new(
            &g,
            paths(&[
                (1, "stadium/a.dat"),
                (2, "aram/char/b.dat"),
                (3, "unreferenced/x"),
            ]),
        )
        .unwrap();
        assert_eq!(proj.modified_ids().unwrap(), Vec::<u64>::new());
        let r = proj.replace(&mut a, b"new stadium").unwrap();
        assert_eq!(r.path, "assets/stadium/a.dat");
        assert_eq!(
            fs::read(root.join("assets/stadium/a.dat")).unwrap(),
            b"new stadium"
        );
        assert_eq!(proj.modified_ids().unwrap(), vec![1]);
        proj.replace(&mut a, b"newer").unwrap(); // the backup keeps the original, not the first edit
        proj.restore(&mut a).unwrap();
        assert_eq!(
            fs::read(root.join("assets/stadium/a.dat")).unwrap(),
            STADIUM
        );
        assert_eq!(proj.modified_ids().unwrap(), Vec::<u64>::new());
        let err = proj.replace(&mut c, b"x").unwrap_err(); // not one of the checkout's assets
        assert!(err.downcast_ref::<ProjectError>().is_some());
        assert!(crate::edit::is_edit_error(&err));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn aram_files_grow_within_the_room_after_the_chunk() {
        let root = checkout("aram");
        let g = Game::detect(Some(&root), None);
        let (mut a, mut b, _c) = entries();
        let proj =
            Project::new(&g, paths(&[(1, "stadium/a.dat"), (2, "aram/char/b.dat")])).unwrap();
        proj.replace(&mut b, &[b'm'; 0x80]).unwrap(); // fills its place exactly
        proj.replace(&mut b, &[b'm'; 0x81]).unwrap(); // goes after the chunk's end
        let much = vec![b'm'; aram::MAX_GROWTH as usize + 1];
        let err = proj.replace(&mut b, &much).unwrap_err();
        assert!(err.to_string().contains("ARAM"));
        proj.replace(&mut a, &[b's'; 0x1000]).unwrap(); // outside the chunk files may grow
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn editor_for_picks_the_project_in_a_checkout() {
        let root = checkout("editor-for");
        let g = Game::detect(Some(&root), None);
        assert!(matches!(
            editor_for(&g, paths(&[])).unwrap(),
            Editing::Project(_)
        ));
        // the disc editor refuses a checkout: its code is built from C source
        assert!(Editor::new(&g).is_err());
        let _ = fs::remove_dir_all(&root);
    }
}
