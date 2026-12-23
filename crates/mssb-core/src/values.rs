//! The game's own numbers: the tables of values in main.dol and the RELs.
//!
//! The source index says where each table is, what type it holds and what uses it, so the
//! editor can show any of them and change most. On an extracted disc a change patches the
//! executable, and the journal keeps the original bytes. A decomp folder builds the
//! executables from C, so there a change rewrites the numbers in the table's definition.
//!
//! An array the source declares as `char` holds text, one string to a row (`ctext`).
//!
//! `game_values.json` gives the tables people look for a title, labels and a word of help.
//! Every other typed table is listed under its name in the source.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::SystemTime;

use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::chars;
use crate::ctable::{self, Cell, Literal};
use crate::ctext;
use crate::cver;
use crate::decomp;
use crate::edit::{self, edit_error, Editor, Ref};
use crate::game::Game;
use crate::index::{self, Binary};
use crate::layout::Layout;
use crate::srcindex::{self, SourceIndex, Symbol, Use};
use crate::stadiums;

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
enum Labels {
    /// "stadiums", "characters", or "by10" for a stat in steps of ten.
    Named(String),
    List(Vec<String>),
}

/// What `game_values.json` says about one table.
#[derive(Debug, Clone, Deserialize)]
struct Curated {
    name: String,
    module: String,
    group: String,
    title: String,
    #[serde(default)]
    help: String,
    #[serde(default)]
    unit: String,
    #[serde(default)]
    about: Option<String>,
    rows: Labels,
    cols: Labels,
    #[serde(default)]
    row_word: String,
    #[serde(default)]
    col_word: String,
    /// The type and shape, for a table the source keeps in a struct.
    #[serde(default, rename = "type")]
    ty: Option<String>,
    #[serde(default)]
    dims: Option<Vec<usize>>,
}

static CURATED: LazyLock<Vec<Curated>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("game_values.json")).expect("game_values.json is valid")
});

/// A table's number type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Num {
    F32,
    F64,
    Int { size: usize, signed: bool },
}

impl Num {
    fn parse(s: &str) -> Option<Num> {
        let int = |size, signed| Some(Num::Int { size, signed });
        match s {
            "f32" => Some(Num::F32),
            "f64" => Some(Num::F64),
            "u8" => int(1, false),
            "s8" => int(1, true),
            "u16" => int(2, false),
            "s16" => int(2, true),
            "u32" => int(4, false),
            "s32" => int(4, true),
            _ => None,
        }
    }

    fn size(self) -> usize {
        match self {
            Num::F32 => 4,
            Num::F64 => 8,
            Num::Int { size, .. } => size,
        }
    }

    fn is_float(self) -> bool {
        matches!(self, Num::F32 | Num::F64)
    }

    /// Reads one big-endian number. A float comes back as the shortest decimal for it.
    fn read(self, b: &[u8]) -> f64 {
        match self {
            Num::F32 => short(f32::from_be_bytes([b[0], b[1], b[2], b[3]])),
            Num::F64 => f64::from_be_bytes(b[..8].try_into().unwrap_or_default()),
            Num::Int { size, signed } => {
                let v = b[..size].iter().fold(0i64, |v, x| (v << 8) | *x as i64);
                let top = 1i64 << (size * 8 - 1);
                (if signed && v >= top { v - 2 * top } else { v }) as f64
            }
        }
    }

    fn write(self, v: f64, out: &mut [u8]) {
        match self {
            Num::F32 => out.copy_from_slice(&(v as f32).to_be_bytes()),
            Num::F64 => out.copy_from_slice(&v.to_be_bytes()),
            Num::Int { size, .. } => out.copy_from_slice(&(v as i64).to_be_bytes()[8 - size..]),
        }
    }

    /// Why `v` can't go in this table, if it can't.
    fn refuse(self, v: f64) -> Option<String> {
        match self {
            _ if !v.is_finite() => Some("that isn't a number".into()),
            Num::F32 if !(v as f32).is_finite() => Some(format!("{v} is too large")),
            Num::Int { size, signed } => {
                let n = 1i64 << (size * 8);
                let (lo, hi) = if signed {
                    (-n / 2, n / 2 - 1)
                } else {
                    (0, n - 1)
                };
                if v.fract() != 0.0 {
                    Some(format!("{v} isn't a whole number"))
                } else if v < lo as f64 || v > hi as f64 {
                    Some(format!("{v} is outside {lo} to {hi}"))
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// Whether two values are the same once stored.
    fn same(self, a: f64, b: f64) -> bool {
        match self {
            Num::F32 => (a as f32).to_bits() == (b as f32).to_bits(),
            Num::F64 => a.to_bits() == b.to_bits(),
            Num::Int { .. } => a == b,
        }
    }
}

/// What one cell of a table is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Num(Num),
    /// A string in this many bytes.
    Text(usize),
}

/// What one cell holds.
#[derive(Debug, Clone, PartialEq)]
enum Val {
    Num(f64),
    /// All the bytes of a string's cell, zeros included.
    Text(Vec<u8>),
}

/// A new value for a cell.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum Change {
    Num(f64),
    Text(String),
}

impl Kind {
    fn size(self) -> usize {
        match self {
            Kind::Num(n) => n.size(),
            Kind::Text(n) => n,
        }
    }

    fn read(self, b: &[u8]) -> Val {
        match self {
            Kind::Num(n) => Val::Num(n.read(b)),
            Kind::Text(_) => Val::Text(b.to_vec()),
        }
    }

    /// The value as it is stored for `c`, or why it can't be.
    fn take(self, c: &Change, original: &Val) -> std::result::Result<Val, String> {
        match (self, c, original) {
            (Kind::Num(n), Change::Num(v), _) => match n.refuse(*v) {
                Some(why) => Err(why),
                None => Ok(Val::Num(*v)),
            },
            (Kind::Text(_), Change::Text(t), Val::Text(o)) => {
                ctext::cell(t, o).map(Val::Text).map_err(|e| e.to_string())
            }
            (Kind::Num(_), _, _) => Err("this table holds numbers".into()),
            (Kind::Text(_), _, _) => Err("this table holds text".into()),
        }
    }

    /// Whether two values are the same once stored.
    fn same(self, a: &Val, b: &Val) -> bool {
        match (self, a, b) {
            (Kind::Num(n), Val::Num(a), Val::Num(b)) => n.same(*a, *b),
            _ => a == b,
        }
    }
}

impl Val {
    /// For the editor. Null is a number JSON has no word for (infinity, not a number).
    fn json(&self) -> Value {
        match self {
            Val::Num(v) => Value::from(*v),
            Val::Text(b) => Value::from(ctext::show(b)),
        }
    }
}

/// 0.44f32 as 0.44, not 0.4399999976158142.
fn short(v: f32) -> f64 {
    v.to_string().parse().unwrap_or(v as f64)
}

/// One table in the list.
#[derive(Debug, Clone, Serialize)]
pub struct TableInfo {
    pub key: String,
    pub name: String,
    pub title: Option<String>,
    pub group: String,
    pub module: String,
    pub file: Option<String>,
    pub line: Option<u32>,
    #[serde(rename = "type")]
    pub ty: String,
    pub dims: Vec<usize>,
    pub count: usize,
    pub note: Option<String>,
    pub help: String,
    pub curated: bool,
    pub about: Option<String>,
    pub changed: bool,
}

/// The list of tables, and whether this game's build has any.
#[derive(Debug, Clone, Serialize)]
pub struct TableList {
    pub version_ok: bool,
    pub commit: String,
    pub tables: Vec<TableInfo>,
}

/// One table with its numbers or strings.
#[derive(Debug, Clone, Serialize)]
pub struct Table {
    pub table: TableInfo,
    pub rows: Vec<String>,
    pub cols: Vec<String>,
    pub unit: String,
    pub help: String,
    /// Row by row: numbers, null for one JSON has no word for, or strings.
    pub values: Vec<Value>,
    pub original: Vec<Value>,
    /// The most bytes each string takes. Empty for a table of numbers.
    pub room: Vec<usize>,
    /// Elements that can be seen but not changed.
    pub locked: Vec<usize>,
    pub editable: bool,
    pub why_not: Option<String>,
    /// The other releases that a change here changes too, and how many of the values they share.
    pub shared: Vec<&'static str>,
    pub shared_count: usize,
    pub by: Vec<Use>,
    pub by_total: usize,
}

/// Where an entry's record sits, and the code that uses the table holding it.
#[derive(Debug, Clone, Serialize)]
pub struct FileUse {
    pub table: String,
    pub module: String,
    pub offset: u64,
    pub file: Option<String>,
    pub line: Option<u32>,
    pub debug: bool,
    pub by: Vec<Use>,
    pub by_total: usize,
}

/// A symbol that can be shown as numbers or strings.
struct Spec<'a> {
    sym: &'a Symbol,
    kind: Kind,
    ty: &'a str,
    /// The shape of its cells. A string is one cell, so its length isn't here.
    dims: Vec<usize>,
    curated: Option<&'static Curated>,
}

impl Spec<'_> {
    fn count(&self) -> usize {
        self.dims.iter().product::<usize>()
    }

    fn key(&self) -> String {
        let s = self.sym;
        format!("{}:{}:{:#x}", s.module, s.section, s.addr)
    }

    fn bytes(&self) -> usize {
        self.count() * self.kind.size()
    }

    fn address(&self) -> Ref {
        Ref {
            module: self.sym.module.clone(),
            section: self.sym.section.clone(),
            addr: self.sym.addr,
        }
    }

    fn decode(&self, b: &[u8]) -> Vec<Val> {
        b.chunks_exact(self.kind.size())
            .map(|c| self.kind.read(c))
            .collect()
    }

    fn info(&self, changed: bool) -> TableInfo {
        let c = self.curated;
        let mut dims = self.dims.clone();
        if let Kind::Text(n) = self.kind {
            dims.push(n);
        }
        TableInfo {
            key: self.key(),
            name: self.sym.name.clone(),
            title: c.map(|c| c.title.clone()),
            group: c.map(|c| c.group.clone()).unwrap_or_default(),
            module: self.sym.module.clone(),
            file: self.sym.file.clone(),
            line: self.sym.line,
            ty: self.ty.to_string(),
            dims,
            count: self.count(),
            note: self.sym.note.clone(),
            help: c.map(|c| c.help.clone()).unwrap_or_default(),
            curated: c.is_some(),
            about: c.and_then(|c| c.about.clone()),
            changed,
        }
    }

    /// Row and column headings.
    fn labels(&self) -> (Vec<String>, Vec<String>) {
        let n = self.count();
        if let Some(c) = self.curated {
            let cols_n = match &c.cols {
                Labels::List(v) => v.len(),
                _ if matches!(self.kind, Kind::Text(_)) => 1,
                _ => self.dims.last().copied().unwrap_or(1),
            };
            return (
                headings(&c.rows, n / cols_n.max(1), &c.row_word),
                headings(&c.cols, cols_n, &c.col_word),
            );
        }
        let numbers = |n: usize| (0..n).map(|i| i.to_string()).collect::<Vec<_>>();
        let row = |lead: &[usize], mut i: usize| {
            let mut parts = Vec::new();
            for d in lead.iter().rev() {
                parts.push((i % d).to_string());
                i /= d;
            }
            parts.reverse();
            parts.join(", ")
        };
        match (self.kind, self.dims.as_slice()) {
            (Kind::Text(_), lead) => ((0..n).map(|i| row(lead, i)).collect(), vec!["Text".into()]),
            (_, []) => (vec![String::new()], vec!["Value".into()]),
            (_, [n]) => (numbers(*n), vec!["Value".into()]),
            (_, [lead @ .., last]) => (
                (0..n / last).map(|i| row(lead, i)).collect(),
                numbers(*last),
            ),
        }
    }
}

/// `n` headings from the overlay's list or named set, numbered where it runs out.
fn headings(l: &Labels, n: usize, word: &str) -> Vec<String> {
    let owned = |v: &[&str]| v.iter().map(|s| s.to_string()).collect();
    let mut out: Vec<String> = match l {
        Labels::List(v) => v.clone(),
        Labels::Named(s) => match s.as_str() {
            "stadiums" => owned(&stadiums::NAMES[..]),
            "characters" => owned(&chars::SLOT_NAMES[..]),
            "by10" => (0..n).map(|i| format!("{word} {}", i * 10)).collect(),
            _ => Vec::new(),
        },
    };
    out.truncate(n);
    out.extend((out.len()..n).map(|i| i.to_string()));
    out
}

fn is_bss(s: &Symbol) -> bool {
    s.section.contains("bss")
}

/// The spec of a symbol, when its type is known and it fits its place.
fn spec(sym: &Symbol) -> Option<Spec<'_>> {
    if is_bss(sym) {
        return None;
    }
    let curated = CURATED
        .iter()
        .find(|c| c.name == sym.name && c.module == sym.module);
    let ty = curated.and_then(|c| c.ty.as_deref());
    let dims = curated.and_then(|c| c.dims.clone());
    // the shape written by hand is the American table's; another release's can be smaller
    shaped(sym, curated, ty, dims).or_else(|| shaped(sym, curated, None, None))
}

fn shaped<'a>(
    sym: &'a Symbol,
    curated: Option<&'static Curated>,
    ty: Option<&'static str>,
    dims: Option<Vec<usize>>,
) -> Option<Spec<'a>> {
    let ty: &'a str = ty.or(sym.ty.as_deref())?;
    let mut dims = dims.unwrap_or_else(|| sym.dims.clone());
    let (kind, ty) = match (ty, dims.last()) {
        ("char", Some(&n)) if n > 0 => {
            dims.pop();
            (Kind::Text(n), ty)
        }
        // one char on its own is a small number
        ("char", _) => (Kind::Num(Num::parse("s8")?), "s8"),
        _ => (Kind::Num(Num::parse(ty)?), ty),
    };
    let s = Spec {
        sym,
        kind,
        ty,
        dims,
        curated,
    };
    (s.count() > 0 && s.bytes() as u64 <= sym.size).then_some(s)
}

fn all_specs(ix: &SourceIndex) -> impl Iterator<Item = Spec<'_>> {
    ix.symbols.iter().filter_map(spec)
}

fn find<'a>(ix: &'a SourceIndex, key: &str) -> Result<Spec<'a>> {
    let r = Ref::parse(key).ok().flatten();
    r.and_then(|r| {
        ix.symbols
            .iter()
            .find(|s| s.addr == r.addr && s.module == r.module && s.section == r.section)
    })
    .and_then(spec)
    .ok_or_else(|| anyhow!("table \"{key}\" is not in the game"))
}

/// The table's bytes in an executable.
fn slice<'a>(b: &'a Binary, s: &Spec<'_>) -> Result<&'a [u8]> {
    let (addr, len) = (s.sym.addr, s.bytes() as u64);
    b.sections
        .iter()
        // main.dol's sections are told apart by address: the scan has no names for them
        .filter(|sec| b.module == "dol" || sec.name == s.sym.section)
        .find(|sec| addr >= sec.base && addr + len <= sec.base + sec.len as u64)
        .and_then(|sec| {
            let at = sec.offset + (addr - sec.base) as usize;
            b.data.get(at..at + len as usize)
        })
        .ok_or_else(|| anyhow!("{} isn't readable here", s.sym.name))
}

/// Whether the executables have the stock game's data sections. A game built with code or
/// data of its own keeps its tables elsewhere, and reading them here would show nonsense.
fn stock_shape(ix: &SourceIndex, bins: &[Binary]) -> bool {
    let near = |len: u64, end: u64| len >= end && len - end < 64;
    let mut ends: BTreeMap<(&str, &str), u64> = BTreeMap::new();
    for s in ix.symbols.iter().filter(|s| !is_bss(s)) {
        // main.dol has one address space, so its last section speaks for the rest
        let section = if s.module == "dol" { "" } else { &s.section };
        let e = ends.entry((&s.module, section)).or_default();
        *e = (*e).max(s.addr + s.size);
    }
    ends.iter().all(|((module, section), end)| {
        bins.iter().filter(|b| b.module == *module).any(|b| {
            let mut secs = b.sections.iter();
            if section.is_empty() {
                let last = secs.map(|x| x.base + x.len as u64).max();
                return last.is_some_and(|x| near(x, *end));
            }
            secs.any(|x| x.name == *section && near(x.len as u64, *end))
        })
    })
}

/// A C file, read again only when it changes on disk.
struct Source {
    path: PathBuf,
    text: ctable::Source,
}

type Stamp = (Option<SystemTime>, u64);
type SourceCache = HashMap<(PathBuf, i64), (Stamp, Arc<Source>)>;

static SOURCES: LazyLock<Mutex<SourceCache>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn source(path: &Path, version: i64) -> Result<Arc<Source>> {
    let m = fs::metadata(path)?;
    let stamp = (m.modified().ok(), m.len());
    let mut cache = SOURCES.lock().unwrap_or_else(|e| e.into_inner());
    let key = (path.to_path_buf(), version);
    if let Some((s, src)) = cache.get(&key) {
        if *s == stamp {
            return Ok(src.clone());
        }
    }
    let src = Arc::new(Source {
        path: path.to_path_buf(),
        text: ctable::Source::new(fs::read_to_string(path)?, version),
    });
    cache.insert(key, (stamp, src.clone()));
    Ok(src)
}

/// The C files of a decomp folder, and which of them define each name.
struct Tree {
    root: PathBuf,
    by_name: HashMap<String, Vec<Arc<Source>>>,
}

impl Tree {
    fn open(root: &Path, version: i64) -> Tree {
        let mut files = Vec::new();
        walk(&root.join("src"), &mut files);
        let mut by_name: HashMap<String, Vec<Arc<Source>>> = HashMap::new();
        // a file that isn't UTF-8 can't be edited safely, so its tables count as not there
        for src in files.iter().filter_map(|f| source(f, version).ok()) {
            for name in src.text.names() {
                by_name
                    .entry(name.to_string())
                    .or_default()
                    .push(src.clone());
            }
        }
        Tree {
            root: root.to_path_buf(),
            by_name,
        }
    }

    /// The file defining the table: the one the index names, or the only one that has it.
    fn find(&self, sym: &Symbol) -> Option<&Arc<Source>> {
        let v = self.by_name.get(&sym.name)?;
        let named = sym.file.as_ref().map(|f| self.root.join(f));
        let exact = v.iter().find(|s| named.as_ref() == Some(&s.path));
        exact.or(if v.len() == 1 { v.first() } else { None })
    }
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for p in rd.flatten().map(|e| e.path()) {
        if p.is_dir() {
            walk(&p, out);
        } else if p.extension().is_some_and(|x| x == "c") {
            out.push(p);
        }
    }
}

/// The journal's original bytes of each changed table.
fn journal_values(game: &Game) -> Result<BTreeMap<String, Vec<u8>>> {
    let j = edit::load_journal(game)?;
    let mut out = BTreeMap::new();
    if let Some(m) = j.get("_values").and_then(Value::as_object) {
        for (k, v) in m {
            out.insert(k.clone(), edit::unhex(v.as_str().unwrap_or(""))?);
        }
    }
    Ok(out)
}

/// What a table holds.
struct Cells {
    now: Vec<Val>,
    original: Vec<Val>,
    /// Elements that can't be changed.
    locked: Vec<usize>,
    /// Why none can.
    why_not: Option<String>,
    /// How many of the elements each other release is built with too.
    shared: BTreeMap<&'static str, usize>,
}

/// The game's tables of values.
pub struct Values<'a> {
    game: &'a Game,
    layout: &'a Layout,
    ix: Arc<SourceIndex>,
    /// The executables. A decomp folder's are the originals from the disc.
    bins: Vec<Binary>,
    tree: Option<Tree>,
    originals: BTreeMap<String, Vec<u8>>,
    ok: bool,
}

impl<'a> Values<'a> {
    pub fn open(game: &'a Game, layout: &'a Layout) -> Result<Values<'a>> {
        // no index is an empty one
        let key = game.version.as_ref().map_or("", |v| v.key.as_str());
        let ix = srcindex::load(key)?;
        let mut out = Values {
            game,
            layout,
            bins: Vec::new(),
            tree: None,
            originals: BTreeMap::new(),
            ok: !ix.symbols.is_empty(),
            ix,
        };
        if out.ok {
            out.bins = out.binaries()?;
            out.ok = stock_shape(&out.ix, &out.bins);
        }
        if out.ok {
            match game.project_root().filter(|_| game.project()) {
                Some(root) => {
                    let version = cver::build(key).map_or(0, |b| b.version);
                    out.tree = Some(Tree::open(root, version));
                }
                None => out.originals = journal_values(game)?,
            }
        }
        Ok(out)
    }

    fn binaries(&self) -> Result<Vec<Binary>> {
        let game = self.game;
        let aaaa = game.files_dir.as_ref().map(|d| d.join("aaaa.dat"));
        let on_disc = game.writable() && !game.project();
        let Some(aaaa) = aaaa.filter(|a| on_disc && a.exists()) else {
            return index::load_binaries(game, self.layout);
        };
        // the editor may have packed a REL again, so its size comes from main.dol
        let dol = game
            .dol_path()
            .ok_or_else(|| anyhow!("the game folder has no sys/main.dol"))?;
        let dol = index::load_dol(&dol)?;
        let mut out = Vec::new();
        for (m, _) in index::REL_MODULES {
            let d = edit::current_rel(&aaaa, &dol.data, self.layout, m)?;
            out.push(index::load_rel_bytes(m, &d)?);
        }
        out.push(dol);
        Ok(out)
    }

    fn bytes(&self, s: &Spec<'_>) -> Result<&[u8]> {
        let b = self
            .bins
            .iter()
            .find(|b| b.module == s.sym.module)
            .ok_or_else(|| anyhow!("{} isn't readable here", s.sym.module))?;
        slice(b, s)
    }

    /// The table's cells. A string that is more than plain text can't be changed: what the
    /// editor shows would lose the rest of its bytes.
    fn read(&self, s: &Spec<'_>) -> Result<Cells> {
        let mut out = self.read_all(s)?;
        let odd = |v: &Val| matches!(v, Val::Text(b) if !ctext::plain(b));
        for i in 0..out.now.len() {
            if (odd(&out.now[i]) || odd(&out.original[i])) && !out.locked.contains(&i) {
                out.locked.push(i);
            }
        }
        if out.why_not.is_none() && out.locked.len() == out.now.len() {
            out.why_not = Some("This table holds more than plain text.".into());
        }
        Ok(out)
    }

    fn read_all(&self, s: &Spec<'_>) -> Result<Cells> {
        let now = s.decode(self.bytes(s)?);
        let Some(tree) = &self.tree else {
            let original = match self.originals.get(&s.key()) {
                Some(b) if b.len() == s.bytes() => s.decode(b),
                _ => now.clone(),
            };
            let why_not = (!self.game.writable()).then(|| "This game is view only.".to_string());
            return Ok(Cells {
                now,
                original,
                locked: Vec::new(),
                why_not,
                shared: BTreeMap::new(),
            });
        };
        // the disc's executables hold the original; the source holds what will be built
        let mut out = Cells {
            now: now.clone(),
            original: now,
            locked: Vec::new(),
            why_not: None,
            shared: BTreeMap::new(),
        };
        let Some(src) = tree.find(s.sym) else {
            out.why_not = Some(
                "This folder's source doesn't define this table, or defines it more than once, \
                 so it can't be changed here."
                    .into(),
            );
            return Ok(out);
        };
        // a folder made from another commit can store the same bytes as another type, and
        // its numbers then mean something else
        if s.sym.ty.is_some() && src.text.number_type(&s.sym.name) != s.sym.ty.as_deref() {
            out.why_not = Some(
                "This folder's source is from another version of the decomp and writes this \
                 table in another form, so it can't be changed here."
                    .into(),
            );
            return Ok(out);
        }
        let cells = match src.text.read(&s.sym.name, &s.dims) {
            Ok(c) => c,
            Err(e) => {
                out.why_not = Some(format!("This table can't be changed here: {e}."));
                return Ok(out);
            }
        };
        // one macro or string can stand for many elements, and then what follows it isn't
        // where it seems to be. The table comes up short in that case.
        let plain = match s.kind {
            Kind::Num(_) => "The source doesn't write this table as plain numbers.",
            Kind::Text(_) => "The source doesn't write this table as plain text.",
        };
        let fits = |c: &Cell| match (s.kind, c) {
            (_, Cell::Missing) | (Kind::Num(_), Cell::Number(_)) => true,
            (Kind::Text(n), Cell::Text(_, b)) => b.len() <= n,
            _ => false,
        };
        if !cells.iter().all(fits) && cells.contains(&Cell::Missing) {
            out.why_not = Some(plain.into());
            return Ok(out);
        }
        for (i, c) in cells.iter().enumerate() {
            if let Cell::Number(Literal { at, .. }) | Cell::Text(at, _) = c {
                for word in src.text.shared(at.start) {
                    *out.shared.entry(word).or_default() += 1;
                }
            }
            let mut b = vec![0; s.kind.size()];
            match (s.kind, c) {
                (Kind::Num(n), Cell::Number(l)) => {
                    // through the stored form: 0xFFFFFFFF in an s32 table is -1
                    n.write(l.value, &mut b);
                    out.now[i] = s.kind.read(&b);
                }
                (Kind::Text(n), Cell::Text(_, t)) if t.len() <= n => {
                    b[..t.len()].copy_from_slice(t);
                    out.now[i] = s.kind.read(&b);
                }
                (_, Cell::Missing) => {
                    out.now[i] = s.kind.read(&b);
                    out.locked.push(i);
                }
                _ => out.locked.push(i),
            }
        }
        if out.locked.len() == cells.len() {
            out.why_not = Some(plain.into());
        }
        Ok(out)
    }

    fn changed(&self, s: &Spec<'_>) -> bool {
        if self.tree.is_none() {
            return self.originals.contains_key(&s.key());
        }
        self.read(s).is_ok_and(|n| differs(s, &n))
    }

    pub fn list(&self) -> TableList {
        let mut tables: Vec<TableInfo> = Vec::new();
        if self.ok {
            tables = all_specs(&self.ix)
                .filter(|s| self.bytes(s).is_ok())
                .map(|s| s.info(self.changed(&s)))
                .collect();
            tables.sort_by_key(|t| {
                CURATED
                    .iter()
                    .position(|c| c.name == t.name && c.module == t.module)
                    .unwrap_or(usize::MAX)
            });
        }
        TableList {
            version_ok: self.ok,
            commit: self.ix.commit.clone(),
            tables,
        }
    }

    /// The keys of the tables that differ from the original game.
    pub fn modified(&self) -> Vec<String> {
        if !self.ok {
            return Vec::new();
        }
        if self.tree.is_none() {
            return self.originals.keys().cloned().collect();
        }
        all_specs(&self.ix)
            .filter(|s| self.changed(s))
            .map(|s| s.key())
            .collect()
    }

    /// Whether to say what a change does to the other releases: always in a folder open as
    /// the Japanese one, and in one open as the American release when it has another's files.
    fn tell_shared(&self) -> bool {
        let Some(root) = self.game.project_root() else {
            return false;
        };
        let here = self.game.release.key;
        here != decomp::RELEASES[0].key
            || decomp::RELEASES
                .iter()
                .any(|r| r.key != here && decomp::extracted(root, r))
    }

    fn check(&self) -> Result<()> {
        if !self.ok {
            return edit_error(
                "game values can only be shown for an American or Japanese copy whose code is \
                 the original",
            );
        }
        Ok(())
    }

    pub fn table(&self, key: &str) -> Result<Table> {
        self.check()?;
        let s = find(&self.ix, key)?;
        let n = self.read(&s)?;
        let changed = differs(&s, &n);
        let json = |v: &[Val]| v.iter().map(Val::json).collect();
        let room = |v: &Val| match v {
            Val::Text(b) => Some(ctext::room(b)),
            Val::Num(_) => None,
        };
        let (rows, cols) = s.labels();
        let c = s.curated;
        let shared = if n.why_not.is_none() && self.tell_shared() {
            n.shared
        } else {
            BTreeMap::new()
        };
        Ok(Table {
            table: s.info(changed),
            rows,
            cols,
            unit: c.map(|c| c.unit.clone()).unwrap_or_default(),
            help: c.map(|c| c.help.clone()).unwrap_or_default(),
            values: json(&n.now),
            original: json(&n.original),
            room: n.original.iter().filter_map(room).collect(),
            locked: n.locked,
            editable: n.why_not.is_none(),
            why_not: n.why_not,
            shared_count: shared.values().copied().max().unwrap_or(0),
            shared: shared.into_keys().collect(),
            by: s.sym.uses.clone(),
            by_total: s.sym.uses_total,
        })
    }

    /// Writes new values in the given cells.
    pub fn save(&self, key: &str, changes: &BTreeMap<usize, Change>) -> Result<()> {
        self.check()?;
        let s = find(&self.ix, key)?;
        let n = self.read(&s)?;
        if let Some(w) = n.why_not {
            return edit_error(w);
        }
        let mut edits = Vec::new();
        for (&i, c) in changes {
            if i >= n.now.len() || n.locked.contains(&i) {
                return edit_error(format!(
                    "value {} of {} can't be changed",
                    i + 1,
                    s.sym.name
                ));
            }
            let v = match s.kind.take(c, &n.original[i]) {
                Ok(v) => v,
                Err(why) => return edit_error(why),
            };
            if !s.kind.same(&n.now[i], &v) {
                edits.push((i, v));
            }
        }
        if edits.is_empty() {
            return Ok(());
        }
        if let Some(tree) = &self.tree {
            let src = tree
                .find(s.sym)
                .ok_or_else(|| anyhow!("{} isn't readable here", s.sym.name))?;
            let (mut numbers, mut texts) = (Vec::new(), Vec::new());
            for (i, v) in edits {
                match v {
                    Val::Num(v) => numbers.push((i, v)),
                    Val::Text(b) => texts.push((i, b)),
                }
            }
            let out = match s.kind {
                Kind::Num(n) => {
                    let kind = (n == Num::F32, n.is_float());
                    src.text.write(&s.sym.name, &s.dims, kind, &numbers)?
                }
                Kind::Text(_) => src.text.write_text(&s.sym.name, &s.dims, &texts)?,
            };
            let tmp = src.path.with_extension("c.tmp");
            fs::write(&tmp, out)?;
            fs::rename(&tmp, &src.path)?;
            return Ok(());
        }
        let now = self.bytes(&s)?;
        let mut new = now.to_vec();
        let size = s.kind.size();
        for (i, v) in edits {
            let to = &mut new[i * size..(i + 1) * size];
            match (s.kind, v) {
                (Kind::Num(n), Val::Num(v)) => n.write(v, to),
                (_, Val::Text(b)) => to.copy_from_slice(&b),
                _ => {}
            }
        }
        Editor::new(self.game)?.write_values(&s.address(), now, &new)
    }

    /// Puts a table's original numbers back.
    pub fn restore(&self, key: &str) -> Result<()> {
        self.check()?;
        let s = find(&self.ix, key)?;
        if self.tree.is_none() {
            let Some(original) = self.originals.get(&s.key()) else {
                return Ok(());
            };
            // byte for byte, so a table with odd floats comes back exactly too
            let now = self.bytes(&s)?;
            return Editor::new(self.game)?.write_values(&s.address(), now, original);
        }
        let n = self.read(&s)?;
        let back = (0..n.now.len())
            .filter(|i| !n.locked.contains(i))
            .map(|i| {
                let c = match &n.original[i] {
                    Val::Num(v) => Change::Num(*v),
                    Val::Text(b) => Change::Text(ctext::show(b)),
                };
                (i, c)
            })
            .collect();
        self.save(key, &back)
    }
}

fn differs(s: &Spec<'_>, n: &Cells) -> bool {
    n.now
        .iter()
        .zip(&n.original)
        .any(|(a, b)| !s.kind.same(a, b))
}

/// What uses the tables holding an entry's records.
pub fn uses(ix: &SourceIndex, refs: &[String]) -> Vec<FileUse> {
    let mut seen = BTreeSet::new();
    let mut out: Vec<FileUse> = Vec::new();
    for r in refs.iter().filter_map(|r| Ref::parse(r).ok().flatten()) {
        let sym = ix.at(&r.module, &r.section, r.addr).or_else(|| {
            // the scan calls every data section of main.dol ".data"
            ix.symbols
                .iter()
                .filter(|s| r.module == "dol" && s.module == "dol")
                .find(|s| r.addr >= s.addr && r.addr < s.addr + s.size)
        });
        let Some(s) = sym else { continue };
        if !seen.insert((&s.module, &s.section, s.addr)) {
            continue;
        }
        out.push(FileUse {
            table: s.name.clone(),
            module: s.module.clone(),
            offset: r.addr - s.addr,
            file: s.file.clone(),
            line: s.line,
            debug: s.module == "debug",
            by: s.uses.clone(),
            by_total: s.uses_total,
        });
    }
    out.sort_by_key(|u| u.debug);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_survive_a_round_trip() {
        for (ty, v) in [
            ("u8", 255.0),
            ("s8", -128.0),
            ("s16", -2.0),
            ("u32", 4294967295.0),
            ("f32", 0.44),
            ("f64", 0.1),
        ] {
            let n = Num::parse(ty).unwrap();
            let mut b = vec![0; n.size()];
            assert_eq!(n.refuse(v), None);
            n.write(v, &mut b);
            assert_eq!(n.read(&b), v, "{ty}");
        }
        assert!(Num::parse("u8").unwrap().refuse(256.0).is_some());
        assert!(Num::parse("s16").unwrap().refuse(0.5).is_some());
        assert!(Num::F32.refuse(1e300).is_some());
    }

    #[test]
    fn text_has_one_cell_a_string() {
        let sym = |dims: &[usize], size| Symbol {
            module: "debug".into(),
            section: ".data".into(),
            name: "names".into(),
            size,
            ty: Some("char".into()),
            dims: dims.to_vec(),
            ..Default::default()
        };
        let names = sym(&[2, 4], 8);
        let s = spec(&names).unwrap();
        assert_eq!((s.count(), s.bytes()), (2, 8));
        assert_eq!(s.info(false).dims, [2, 4]);
        assert_eq!(s.labels().0, ["0", "1"]);
        let v = s.decode(b"ON\0\0OFF\0");
        assert_eq!(v[1].json(), "OFF");
        let take = |t: &str| s.kind.take(&Change::Text(t.into()), &v[0]);
        assert_eq!(take("MIX"), Ok(Val::Text(b"MIX\0".to_vec())));
        assert!(take("LONG").is_err());
        assert!(s.kind.take(&Change::Num(1.0), &v[0]).is_err());

        let title = sym(&[4], 4);
        let s = spec(&title).unwrap();
        assert_eq!((s.count(), s.labels().0), (1, vec![String::new()]));
        let letter = sym(&[], 1);
        assert_eq!(spec(&letter).unwrap().ty, "s8");
    }

    #[test]
    fn labelled_tables_match_the_source_index() {
        for key in srcindex::VERSIONS {
            let p = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join(format!("../../index/source_{key}.json"));
            let ix: SourceIndex = serde_json::from_str(&fs::read_to_string(p).unwrap()).unwrap();
            for c in CURATED.iter() {
                let sym = ix
                    .symbols
                    .iter()
                    .find(|s| s.name == c.name && s.module == c.module)
                    .unwrap_or_else(|| panic!("{} is not in the {key} index", c.name));
                let s = spec(sym).unwrap_or_else(|| panic!("{} has no type", c.name));
                let (rows, cols) = s.labels();
                assert_eq!(rows.len() * cols.len(), s.count(), "{}", c.name);
                // the headings are written for the American tables' shapes
                for (l, n) in [(&c.rows, rows.len()), (&c.cols, cols.len())] {
                    if let Labels::List(v) = l {
                        assert!(
                            v.len() == n || (key != "GYQE01" && n < v.len()),
                            "{}",
                            c.name
                        );
                    }
                }
            }
        }
    }
}
