//! Undo and Redo for the edits of this session.
//!
//! A route that edits the game says beforehand what it is about to change ([`look`]) and
//! afterwards hands that back ([`done`]), which keeps how each thing was. Undo puts those back
//! and keeps what it replaced, which is the redo.
//!
//! Before it puts anything back, Undo checks that the game still holds what the edit left. A
//! file changed by another program since then is left alone.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{anyhow, bail, Context, Result};
use mssb_core::added;
use mssb_core::clone::{slot_table, Cloner};
use mssb_core::decomp;
use mssb_core::disc::sha1_hex;
use mssb_core::edit::Editor;
use mssb_core::music::{self, installer, tracks};
use mssb_core::store::Store;
use mssb_core::together::Change;
use mssb_core::values::Values;
use serde_json::{json, Value};

use crate::ctx::{Ctx, StoreWrite};
use crate::routes::edit::apply_changes;

/// Something an edit changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Part {
    /// One of the game's files, by its id.
    Entry(u64),
    /// A file of the decomp folder: C source, or one in added/.
    File(PathBuf),
    /// A table of values in an extracted game's code, by its key.
    Table(String),
    /// A streamed track, by its file name.
    Track(String),
    /// A character slot, which can be a clone of another.
    Slot(usize),
}

/// What a part holds.
#[derive(Clone, Debug, PartialEq)]
pub enum State {
    /// What the disc has.
    Original,
    /// There is no such file.
    Missing,
    Bytes(Arc<Vec<u8>>),
    /// A clone of this slot, with or without copies of its files.
    Clone(usize, bool),
}

impl State {
    /// Tells two states apart without keeping both.
    fn print(&self) -> String {
        match self {
            State::Bytes(b) => sha1_hex(b),
            other => format!("{other:?}"),
        }
    }

    fn len(&self) -> usize {
        match self {
            State::Bytes(b) => b.len(),
            _ => 0,
        }
    }
}

/// How a part was, and what the edit left in it.
struct Was {
    part: Part,
    was: State,
    left: String,
}

/// What the user did, for the button: `Replace texture 3 in`, and what it was done to.
#[derive(Clone, Debug)]
pub struct What {
    pub what: String,
    /// The changed file, whose name the page knows better.
    pub entry: Option<u64>,
    /// The name of anything else, or of a file that is gone.
    pub name: String,
}

impl What {
    pub fn new(what: impl Into<String>, name: impl Into<String>) -> What {
        What {
            what: what.into(),
            entry: None,
            name: name.into(),
        }
    }

    pub fn file(what: impl Into<String>, st: &Store, id: u64) -> What {
        let path = st.paths.get(&id).cloned();
        What {
            what: what.into(),
            entry: Some(id),
            name: path
                .or(st.by_id(id).map(|e| e.name.clone()))
                .unwrap_or_else(|| format!("file {id}")),
        }
    }

    fn json(&self) -> Value {
        json!({ "what": self.what, "entry": self.entry, "name": self.name })
    }
}

/// One press of Undo: usually one edit, more for something like Restore everything.
struct Step {
    what: What,
    edits: Vec<Vec<Was>>,
}

impl Step {
    fn len(&self) -> usize {
        self.edits.iter().flatten().map(|w| w.was.len()).sum()
    }
}

/// As much as is kept, in bytes and in steps. The oldest go first.
const MOST_BYTES: usize = 256 << 20;
const MOST_STEPS: usize = 200;

#[derive(Default)]
pub struct History {
    /// The game the steps are of.
    game: String,
    undo: Vec<Step>,
    redo: Vec<Step>,
    /// Edits that come now are one step, of this name.
    joining: Option<Step>,
}

impl History {
    /// Forgets the steps of another game.
    fn of(&mut self, game: String) -> &mut Self {
        if self.game != game {
            *self = History {
                game,
                ..History::default()
            };
        }
        self
    }

    fn record(&mut self, what: What, edit: Vec<Was>) {
        if edit.is_empty() {
            return;
        }
        self.redo.clear();
        match &mut self.joining {
            Some(s) => s.edits.push(edit),
            None => self.push(Step {
                what,
                edits: vec![edit],
            }),
        }
    }

    fn push(&mut self, step: Step) {
        self.undo.push(step);
        let mut size: usize = self.undo.iter().map(Step::len).sum();
        // the newest stays, whatever its size
        while self.undo.len() > 1 && (size > MOST_BYTES || self.undo.len() > MOST_STEPS) {
            size -= self.undo.remove(0).len();
        }
    }

    fn end_join(&mut self) {
        if let Some(s) = self.joining.take().filter(|s| !s.edits.is_empty()) {
            self.push(s);
        }
    }

    fn json(&self) -> Value {
        let top = |v: &[Step]| v.last().map(|s| s.what.json());
        json!({ "undo": top(&self.undo), "redo": top(&self.redo) })
    }
}

/// Which game is open, and as which release.
fn game_of(st: &Store) -> String {
    let g = &st.game;
    let at = g.project_root().or(g.files_dir.as_deref());
    format!(
        "{} {}",
        at.unwrap_or(Path::new("")).display(),
        g.release.key
    )
}

/// What Undo and Redo would do.
pub fn state(ctx: &Ctx, st: &Store) -> Value {
    ctx.history().of(game_of(st)).json()
}

/// From here to [`end_join`], every edit is part of one step.
pub fn join(ctx: &Ctx, st: &Store, what: What) {
    let mut h = ctx.history();
    let h = h.of(game_of(st));
    // one that never ended
    h.end_join();
    h.joining = Some(Step {
        what,
        edits: Vec::new(),
    });
}

pub fn end_join(ctx: &Ctx, st: &Store) {
    ctx.history().of(game_of(st)).end_join();
}

/// How each part is now.
fn states(st: &Store, parts: &[Part]) -> Result<Vec<State>> {
    let edited = if parts.iter().any(|p| matches!(p, Part::Entry(_))) {
        st.edited_ids()?
    } else {
        Vec::new()
    };
    let one = |p: &Part| -> Result<State> {
        Ok(match p {
            Part::Entry(id) if st.by_id(*id).is_none() => State::Missing,
            Part::Entry(id) if !edited.contains(id) => State::Original,
            Part::Entry(id) => {
                // as it is on the disk: another program can have changed it
                st.forget_memory(*id);
                State::Bytes(st.bytes(*id)?)
            }
            // Windows and macOS find foo.toml under the name Foo.toml too
            Part::File(p) if other_case(p) => State::Missing,
            Part::File(p) => match std::fs::read(p) {
                Ok(b) => State::Bytes(Arc::new(b)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => State::Missing,
                Err(e) => return Err(e).with_context(|| format!("reading {}", p.display())),
            },
            Part::Table(key) => {
                let v = Values::open(&st.game, &st.layout)?;
                State::Bytes(Arc::new(v.raw(key)?))
            }
            Part::Track(name) => {
                let root = music_root()?;
                let file = tracks::snd_dir(&root).join(name);
                if !file.is_file() {
                    State::Missing
                } else if music::changed(&root, name)? {
                    State::Bytes(Arc::new(std::fs::read(file)?))
                } else {
                    State::Original
                }
            }
            Part::Slot(n) => {
                let ed = Editor::new(&st.game)?;
                match slot_table(Some(&ed)).get(*n) {
                    Some(r) => match r.clone_of {
                        Some(s) => State::Clone(s as usize, r.copy.unwrap_or(true)),
                        None => State::Original,
                    },
                    None => bail!("no slot {n}"),
                }
            }
        })
    };
    parts.iter().map(one).collect()
}

/// Whether the file has this name only when case doesn't count.
fn other_case(p: &Path) -> bool {
    let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned());
    let real = std::fs::canonicalize(p).ok();
    match (real.and_then(|r| name(&r)), name(p)) {
        (Some(real), Some(n)) => real != n && real.to_lowercase() == n.to_lowercase(),
        _ => false,
    }
}

fn music_root() -> Result<PathBuf> {
    music::game_root().ok_or_else(|| anyhow!("this game's music can't be changed"))
}

/// How the parts are before an edit. Keep it, make the edit, and give it to [`done`].
/// Undo never stands in the way of an edit: when something can't be read, the edit goes on
/// and isn't in the list.
pub fn look(st: &Store, parts: Vec<Part>) -> Vec<(Part, State)> {
    match states(st, &parts) {
        Ok(s) => parts.into_iter().zip(s).collect(),
        Err(_) => Vec::new(),
    }
}

/// Remembers an edit that was made.
pub fn done(ctx: &Ctx, st: &Store, what: What, before: Vec<(Part, State)>) {
    let parts: Vec<Part> = before.iter().map(|(p, _)| p.clone()).collect();
    let Ok(now) = states(st, &parts) else {
        return;
    };
    let edit = before
        .into_iter()
        .zip(now)
        .filter(|((_, was), now)| was != now)
        .map(|((part, was), now)| Was {
            part,
            was,
            left: now.print(),
        })
        .collect();
    ctx.history().of(game_of(st)).record(what, edit);
}

/// The parts a clone or its undoing can change: the slot, and every changed file, because
/// changes to files the slot shares or copied go with it.
pub fn slot_parts(st: &Store, slot: usize) -> Vec<Part> {
    let edited = st.edited_ids().unwrap_or_default();
    let ids = edited
        .into_iter()
        .filter(|id| st.by_id(*id).is_some_and(|e| e.archive != "disc"));
    std::iter::once(Part::Slot(slot))
        .chain(ids.map(Part::Entry))
        .collect()
}

/// The files in added/ that one added file is made of.
pub fn added_parts(st: &Store, name: &str) -> Vec<Part> {
    let Some(root) = st.game.project_root() else {
        return Vec::new();
    };
    let files = added::parts(root, name).unwrap_or_default();
    files.into_iter().map(Part::File).collect()
}

/// Runs a change of added/ and remembers it. `name` is the added file it starts from, if there
/// is one, and the change returns the name it leaves, if there is one.
pub fn added<T>(
    ctx: &Ctx,
    st: &mut Store,
    name: Option<&str>,
    what: &str,
    change: impl FnOnce(&mut Store) -> Result<(T, Option<String>)>,
) -> Result<T> {
    let mut before = match name {
        Some(n) => look(st, added_parts(st, n)),
        None => Vec::new(),
    };
    let old = name.map(str::to_string);
    let (out, new) = change(st)?;
    if let Some(n) = &new {
        // what is there only now was made by the change
        for p in added_parts(st, n) {
            if before.iter().all(|(b, _)| *b != p) {
                before.push((p, State::Missing));
            }
        }
    }
    let id = |n: &String| st.added.iter().find(|(_, a)| a.name == *n).map(|(i, _)| *i);
    let what = What {
        what: what.to_string(),
        entry: new.as_ref().and_then(id),
        name: old.or(new).unwrap_or_default(),
    };
    done(ctx, st, what, before);
    Ok(out)
}

/// Which way to go.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Way {
    Undo,
    Redo,
}

/// Undoes the last step, or does the last undone one again. Returns what it was.
pub fn go(ctx: &Ctx, w: &mut StoreWrite<'_>, way: Way) -> Result<Value> {
    let game = game_of(opened(ctx, w)?);
    let step = {
        let mut h = ctx.history();
        let h = h.of(game.clone());
        h.end_join();
        match way {
            Way::Undo => h.undo.pop(),
            Way::Redo => h.redo.pop(),
        }
    };
    let Some(mut step) = step else {
        bail!(match way {
            Way::Undo => "there is nothing to undo",
            Way::Redo => "there is nothing to do again",
        });
    };
    let what = step.what.clone();
    let mut back = Step {
        what: what.clone(),
        edits: Vec::new(),
    };
    let mut failed = None;
    while let Some(edit) = step.edits.pop() {
        match put_back(ctx, w, &edit) {
            Ok(b) => back.edits.push(b),
            Err(Refused::Changed(e)) => {
                // it can never go back, and the ones below it need it to
                step.edits.clear();
                failed = Some(e);
            }
            Err(Refused::Failed(e)) => {
                step.edits.push(edit);
                failed = Some(e);
                break;
            }
        }
    }
    ctx.invalidate();
    {
        let mut h = ctx.history();
        let h = h.of(game);
        let (from, to) = match way {
            Way::Undo => (&mut h.undo, &mut h.redo),
            Way::Redo => (&mut h.redo, &mut h.undo),
        };
        if !step.edits.is_empty() {
            from.push(step);
        }
        if !back.edits.is_empty() {
            to.push(back);
        }
    }
    match failed {
        Some(e) => Err(e),
        None => Ok(what.json()),
    }
}

fn opened<'a>(ctx: &Ctx, w: &'a StoreWrite<'_>) -> Result<&'a Store> {
    w.as_ref().ok_or_else(|| anyhow::Error::new(ctx.no_game()))
}

enum Refused {
    /// The game no longer holds what the edit left.
    Changed(anyhow::Error),
    Failed(anyhow::Error),
}

/// Puts the parts of one edit back, all or none, and returns the edit that undoes that.
fn put_back(ctx: &Ctx, w: &mut StoreWrite<'_>, edit: &[Was]) -> Result<Vec<Was>, Refused> {
    let parts: Vec<Part> = edit.iter().map(|x| x.part.clone()).collect();
    let st = opened(ctx, w).map_err(Refused::Failed)?;
    let now = states(st, &parts).map_err(Refused::Failed)?;
    if let Some((x, _)) = edit.iter().zip(&now).find(|(x, n)| n.print() != x.left) {
        return Err(Refused::Changed(anyhow!(
            "{} was changed by something else since that edit, so it is left as it is",
            shown(st, &x.part)
        )));
    }
    let want: Vec<State> = edit.iter().map(|x| x.was.clone()).collect();
    if let Err(e) = put(ctx, w, &parts, &want) {
        let e = match put(ctx, w, &parts, &now) {
            Ok(()) => e,
            Err(b) => e.context(format!("not everything could be put back ({b:#})")),
        };
        return Err(Refused::Failed(e));
    }
    let st = opened(ctx, w).map_err(Refused::Failed)?;
    // read again, not taken from `want`: that is what the next check compares with
    let left = states(st, &parts).map_err(Refused::Failed)?;
    Ok(parts
        .into_iter()
        .zip(now)
        .zip(left)
        .map(|((part, was), left)| Was {
            part,
            was,
            left: left.print(),
        })
        .collect())
}

fn shown(st: &Store, p: &Part) -> String {
    match p {
        Part::Entry(id) => What::file("", st, *id).name,
        Part::File(f) => {
            let root = st.game.project_root().unwrap_or(Path::new(""));
            let f = f.strip_prefix(root).unwrap_or(f);
            f.to_string_lossy().replace('\\', "/")
        }
        Part::Table(k) => format!("table {k}"),
        Part::Track(t) => t.clone(),
        Part::Slot(n) => format!("character slot {n}"),
    }
}

fn put(ctx: &Ctx, w: &mut StoreWrite<'_>, parts: &[Part], want: &[State]) -> Result<()> {
    // a slot first: it decides what the files below are
    for (p, s) in parts.iter().zip(want) {
        if let Part::Slot(n) = p {
            put_slot(ctx, w, *n, s)?;
        }
    }
    let st = w
        .as_mut()
        .ok_or_else(|| anyhow::Error::new(ctx.no_game()))?;
    // before any file is written: a rename can have changed only the case of its name
    for ((p, s), now) in parts.iter().zip(want).zip(states(st, parts)?) {
        if let (Part::File(f), State::Missing) = (p, s) {
            if now != State::Missing {
                std::fs::remove_file(f).with_context(|| format!("removing {}", f.display()))?;
            }
        }
    }
    let now = states(st, parts)?;
    let mut entries = Vec::new();
    let mut in_added = false;
    for ((p, s), now) in parts.iter().zip(want).zip(now) {
        if let (Part::File(f), Some(root)) = (p, st.game.project_root()) {
            in_added |= f.starts_with(root.join(added::FOLDER));
        }
        if *s == now {
            continue;
        }
        match (p, s) {
            (Part::Entry(id), State::Bytes(b)) => entries.push((*id, Change::Write(b.clone()))),
            (Part::Entry(id), State::Original) => entries.push((*id, Change::Restore)),
            (Part::File(f), State::Bytes(b)) => {
                if let Some(dir) = f.parent() {
                    std::fs::create_dir_all(dir)?;
                }
                added::write_over(f, b)?;
            }
            (Part::Table(k), State::Bytes(b)) => {
                Values::open(&st.game, &st.layout)?.set_raw(k, b)?;
            }
            (Part::Track(t), s) => {
                put_track(t, s)?;
                st.refresh_disc_entries();
            }
            _ => {}
        }
    }
    if in_added {
        st.refresh_added();
        if let Some(root) = st.game.project_root() {
            for (p, s) in parts.iter().zip(want) {
                if let (Part::File(f), State::Missing) = (p, s) {
                    added::forget_empty(root, f);
                }
            }
            // the build writes it too
            let _ = decomp::write_header(root, st.game.release);
        }
    }
    if !entries.is_empty() {
        apply_changes(ctx, st, entries)?;
    }
    Ok(())
}

fn put_track(name: &str, s: &State) -> Result<()> {
    let root = music_root()?;
    let file = tracks::snd_dir(&root).join(name);
    match s {
        State::Original => music::restore(&root, name),
        State::Missing => Ok(std::fs::remove_file(file)?),
        State::Bytes(b) => {
            installer::make_backup(&root, name)?;
            added::write_over(&file, b)
        }
        State::Clone(..) => Ok(()),
    }
}

/// Makes a slot a clone, or its own again. Clones have files of their own, so the game is
/// opened again after it.
fn put_slot(ctx: &Ctx, w: &mut StoreWrite<'_>, slot: usize, s: &State) -> Result<()> {
    let st = opened(ctx, w)?;
    if states(st, &[Part::Slot(slot)])?[0] == *s {
        return Ok(());
    }
    let mut stale = st.clone_ids();
    let made = (|| {
        let mut ed = Editor::new(&st.game)?;
        let mut c = Cloner::new(&mut ed)?;
        match s {
            State::Clone(source, copy) => c.clone_slot(*source, slot, *copy).map(|_| ()),
            _ => c.restore(slot),
        }
    })();
    ctx.load_into(w);
    if let Some(st) = w.as_ref() {
        // these files are now other files under the same number
        stale.extend(st.clone_ids());
        stale.iter().for_each(|&id| st.forget(id));
    }
    made
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(size: usize) -> Vec<Was> {
        vec![Was {
            part: Part::Entry(1),
            was: State::Bytes(Arc::new(vec![0; size])),
            left: String::new(),
        }]
    }

    #[test]
    fn an_edit_ends_what_could_be_done_again() {
        let mut h = History::default();
        h.record(What::new("a", ""), edit(1));
        let s = h.undo.pop().unwrap();
        h.redo.push(s);
        // nothing changed, so nothing is lost
        h.record(What::new("b", ""), Vec::new());
        assert_eq!((h.undo.len(), h.redo.len()), (0, 1));
        h.record(What::new("c", ""), edit(1));
        assert_eq!((h.undo.len(), h.redo.len()), (1, 0));
        assert_eq!(h.json()["undo"]["what"], "c");
        assert!(h.of("another game".into()).undo.is_empty());
    }

    #[test]
    fn joined_edits_are_one_step() {
        let mut h = History::default();
        let step = |what: &str| Step {
            what: What::new(what, ""),
            edits: Vec::new(),
        };
        h.joining = Some(step("all"));
        h.record(What::new("a", ""), edit(1));
        h.record(What::new("b", ""), edit(1));
        h.end_join();
        assert_eq!((h.undo.len(), h.undo[0].edits.len()), (1, 2));
        h.joining = Some(step("nothing"));
        h.end_join();
        assert_eq!(h.undo.len(), 1);
    }

    #[test]
    fn the_oldest_steps_go_first() {
        let mut h = History::default();
        for i in 0..5 {
            h.record(What::new(format!("{i}"), ""), edit(MOST_BYTES / 3));
        }
        let left: Vec<_> = h.undo.iter().map(|s| s.what.what.clone()).collect();
        assert_eq!(left, ["2", "3", "4"]);
        h.record(What::new("big", ""), edit(MOST_BYTES + 1));
        assert_eq!(h.undo.len(), 1);
        for _ in 0..MOST_STEPS + 5 {
            h.record(What::new("small", ""), edit(0));
        }
        assert_eq!(h.undo.len(), MOST_STEPS);
    }
}
