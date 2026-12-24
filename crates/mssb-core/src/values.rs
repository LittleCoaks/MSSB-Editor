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
use crate::cmacro::FileMacros;
use crate::cnames::{self, Constants, Names};
use crate::cstruct::{self, FileDecls, Shape, POINTER};
use crate::ctable::{self, Cell, Literal};
use crate::ctext;
use crate::cver;
use crate::decomp;
use crate::edit::{self, edit_error, Editor, Ref};
use crate::game::Game;
use crate::index::{self, Binary};
use crate::layout::Layout;
use crate::srcindex::{self, SourceIndex, Symbol, Use, HEADER_DIRS};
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

/// A number with a name.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Choice {
    pub value: f64,
    /// The name in the source.
    pub name: String,
    /// The name as words.
    pub label: String,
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
    /// The most bytes each string takes, 0 for a number. Empty for a table of numbers.
    pub room: Vec<usize>,
    /// Lists of named numbers to choose from.
    pub choices: Vec<Vec<Choice>>,
    /// The list for each value, or null. Empty for a table without any.
    pub choose: Vec<Option<usize>>,
    /// The values that are just a number, even if their list has a name for it.
    pub plain: Vec<usize>,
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
    ty: &'a str,
    /// The shape of its elements. A string is one element, so its length isn't here.
    dims: Vec<usize>,
    /// What each element holds, and how many bytes one takes.
    fields: Vec<FieldKind>,
    stride: usize,
    /// How the source nests a struct's values.
    shape: Option<Shape>,
    curated: Option<&'static Curated>,
}

/// One value of a table's element. A plain table has one without a name.
struct FieldKind {
    name: String,
    kind: Kind,
    at: usize,
    /// Its place among all the struct's values, pointers included.
    index: usize,
}

impl Spec<'_> {
    fn elements(&self) -> usize {
        self.dims.iter().product::<usize>()
    }

    /// The number of cells.
    fn count(&self) -> usize {
        self.elements() * self.fields.len()
    }

    fn field(&self, cell: usize) -> &FieldKind {
        &self.fields[cell % self.fields.len()]
    }

    fn kind(&self, cell: usize) -> Kind {
        self.field(cell).kind
    }

    /// Where a cell's bytes are in the table.
    fn at(&self, cell: usize) -> std::ops::Range<usize> {
        let f = self.field(cell);
        let at = cell / self.fields.len() * self.stride + f.at;
        at..at + f.kind.size()
    }

    /// What a cell shares with others that hold the same kind of thing: its field, with
    /// `steps[0].kind` and `steps[1].kind` as one, or its place in a row of numbers.
    fn column(&self, cell: usize) -> String {
        if self.shape.is_some() {
            let mut inside = false;
            let name = self.field(cell).name.chars();
            return name
                .filter(|&c| {
                    let keep = !inside || c == ']';
                    inside = (inside || c == '[') && c != ']';
                    keep
                })
                .collect();
        }
        match self.dims.as_slice() {
            [_, .., last] => (cell % last).to_string(),
            _ => String::new(),
        }
    }

    fn key(&self) -> String {
        let s = self.sym;
        format!("{}:{}:{:#x}", s.module, s.section, s.addr)
    }

    fn bytes(&self) -> usize {
        self.elements() * self.stride
    }

    fn address(&self) -> Ref {
        Ref {
            module: self.sym.module.clone(),
            section: self.sym.section.clone(),
            addr: self.sym.addr,
        }
    }

    fn decode(&self, b: &[u8]) -> Vec<Val> {
        (0..self.count())
            .map(|i| self.kind(i).read(&b[self.at(i)]))
            .collect()
    }

    fn info(&self, changed: bool) -> TableInfo {
        let c = self.curated;
        let mut dims = self.dims.clone();
        if let (None, Kind::Text(n)) = (&self.shape, self.kind(0)) {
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
        // a heading made of the numbers in each dimension says which rate it is for
        let number = |d: usize, i: usize| match self.sym.rate {
            Some(r) if r == d => RATES[i.min(1)].to_string(),
            _ => i.to_string(),
        };
        if let Some(c) = self.curated {
            let cols_n = match &c.cols {
                Labels::List(v) => v.len(),
                _ if self.shape.is_some() => self.fields.len(),
                _ if matches!(self.kind(0), Kind::Text(_)) => 1,
                _ => self.dims.last().copied().unwrap_or(1),
            };
            let mut rows = n / cols_n.max(1);
            let rates = if self.sym.rate == Some(0) {
                rows /= RATES.len();
                &RATES[..]
            } else {
                &[]
            };
            let rows = headings(&c.rows, rows, &c.row_word);
            let of = |rate: &str| {
                let named = |r: &String| match r.as_str() {
                    "" => rate.to_string(),
                    r => format!("{rate}, {r}"),
                };
                rows.iter().map(named).collect::<Vec<_>>()
            };
            let both: Vec<String> = rates.iter().flat_map(|r| of(r)).collect();
            return (
                if both.is_empty() { rows } else { both },
                headings(&c.cols, cols_n, &c.col_word),
            );
        }
        let numbers = |d: usize, n: usize| (0..n).map(|i| number(d, i)).collect::<Vec<_>>();
        let row = |lead: &[usize], mut i: usize| {
            let mut parts = Vec::new();
            for (k, d) in lead.iter().enumerate().rev() {
                parts.push(number(k, i % d));
                i /= d;
            }
            parts.reverse();
            parts.join(", ")
        };
        if self.shape.is_some() {
            let names = self.fields.iter().map(|f| f.name.clone()).collect();
            // one struct on its own reads better as a list of its fields
            return match self.elements() {
                1 => (names, vec!["Value".into()]),
                n => ((0..n).map(|i| row(&self.dims, i)).collect(), names),
            };
        }
        match (self.kind(0), self.dims.as_slice()) {
            (Kind::Text(_), lead) => ((0..n).map(|i| row(lead, i)).collect(), vec!["Text".into()]),
            (_, []) => (vec![String::new()], vec!["Value".into()]),
            (_, [n]) => (numbers(0, *n), vec!["Value".into()]),
            (_, [lead @ .., last]) => (
                (0..n / last).map(|i| row(lead, i)).collect(),
                numbers(lead.len(), *last),
            ),
        }
    }
}

/// The European release runs at either rate, and has some of its numbers for both.
const RATES: [&str; 2] = ["60 Hz", "50 Hz"];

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
fn spec<'a>(ix: &'a SourceIndex, sym: &'a Symbol) -> Option<Spec<'a>> {
    if is_bss(sym) {
        return None;
    }
    let curated = CURATED
        .iter()
        .find(|c| c.name == sym.name && c.module == sym.module);
    let ty = curated.and_then(|c| c.ty.as_deref());
    let mut dims = curated.and_then(|c| c.dims.clone());
    if let (Some(d), Some(0)) = (&mut dims, sym.rate) {
        d.insert(0, RATES.len());
    }
    // each release has the rows of those before it, so the shape written by hand is the largest
    let fewer = |mut d: Vec<usize>| {
        while d.len() > 1 && d[0] > 1 && d.iter().product::<usize>() as u64 > sym.size {
            d[0] -= 1;
        }
        d
    };
    let dims = match ty {
        Some("char") => dims.map(fewer),
        _ => dims,
    };
    shaped(sym, curated, ty, dims)
        .or_else(|| shaped(sym, curated, None, None))
        .or_else(|| records(ix, sym, curated))
}

/// The spec of a table of structs. A pointer's value means nothing outside the running game,
/// so it isn't shown.
fn records<'a>(
    ix: &'a SourceIndex,
    sym: &'a Symbol,
    curated: Option<&'static Curated>,
) -> Option<Spec<'a>> {
    let name = sym.record.as_deref()?;
    let (all, shape) = cstruct::leaves(&ix.structs, name)?;
    let fields: Vec<FieldKind> = all
        .into_iter()
        .enumerate()
        .filter(|(_, l)| l.ty != POINTER)
        .filter_map(|(index, l)| {
            let kind = match l.text {
                Some(n) => Kind::Text(n),
                None if l.ty == "char" => Kind::Num(Num::parse("s8")?),
                None => Kind::Num(Num::parse(&l.ty)?),
            };
            Some(FieldKind {
                name: l.name,
                kind,
                at: l.at as usize,
                index,
            })
        })
        .collect();
    let s = Spec {
        sym,
        ty: name.split('@').next()?.trim_start_matches("struct "),
        dims: sym.dims.clone(),
        fields,
        stride: ix.structs.get(name)?.size as usize,
        shape: Some(shape),
        curated,
    };
    (s.count() > 0 && s.bytes() as u64 <= sym.size).then_some(s)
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
        ty,
        dims,
        stride: kind.size(),
        fields: vec![FieldKind {
            name: String::new(),
            kind,
            at: 0,
            index: 0,
        }],
        shape: None,
        curated,
    };
    (s.count() > 0 && s.bytes() as u64 <= sym.size).then_some(s)
}

fn all_specs(ix: &SourceIndex) -> impl Iterator<Item = Spec<'_>> {
    ix.symbols.iter().filter_map(|s| spec(ix, s))
}

fn find<'a>(ix: &'a SourceIndex, key: &str) -> Result<Spec<'a>> {
    let r = Ref::parse(key).ok().flatten();
    r.and_then(|r| {
        ix.symbols
            .iter()
            .find(|s| s.addr == r.addr && s.module == r.module && s.section == r.section)
    })
    .and_then(|s| spec(ix, s))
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
/// Each file with the state it was read in: its own, and that of the macros and names it uses.
type SourceCache = HashMap<(PathBuf, i64), ((Stamp, u64), Arc<Source>)>;

static SOURCES: LazyLock<Mutex<SourceCache>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn source(
    path: &Path,
    stamp: Stamp,
    version: i64,
    (macros, names, set): (&Arc<FileMacros>, &Arc<Names>, u64),
) -> Result<Arc<Source>> {
    let mut cache = SOURCES.lock().unwrap_or_else(|e| e.into_inner());
    let key = (path.to_path_buf(), version);
    let stamp = (stamp, set);
    if let Some((s, src)) = cache.get(&key) {
        if *s == stamp {
            return Ok(src.clone());
        }
    }
    let src = Arc::new(Source {
        path: path.to_path_buf(),
        text: ctable::Source::new(fs::read_to_string(path)?, version, macros, names),
    });
    cache.insert(key, (stamp, src.clone()));
    Ok(src)
}

type Declared = (Arc<FileDecls>, Arc<FileMacros>, Arc<Constants>);
type DeclCache = HashMap<(PathBuf, i64), (Stamp, Declared)>;

static DECLS: LazyLock<Mutex<DeclCache>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// The declarations, macros and named numbers of one file, read again only when it changes on disk.
fn declarations(path: &Path, stamp: Stamp, version: i64) -> Result<Declared> {
    let mut cache = DECLS.lock().unwrap_or_else(|e| e.into_inner());
    let key = (path.to_path_buf(), version);
    if let Some((s, d)) = cache.get(&key) {
        if *s == stamp {
            return Ok(d.clone());
        }
    }
    let text = String::from_utf8_lossy(&fs::read(path)?).into_owned();
    let text = cver::active(&text, version);
    let d: Declared = (
        FileDecls::scan(&ctable::blank(&text)).into(),
        FileMacros::scan(&text).into(),
        Constants::scan(&text).into(),
    );
    cache.insert(key, (stamp, d.clone()));
    Ok(d)
}

/// The folder the last request was about.
struct LastTree {
    version: i64,
    files: Vec<(PathBuf, Stamp)>,
    tree: Arc<Tree>,
}

static LAST_TREE: Mutex<Option<LastTree>> = Mutex::new(None);

/// The C files of a decomp folder, and which of them define each name.
struct Tree {
    root: PathBuf,
    /// The structs its headers and C files declare.
    decls: cstruct::Decls,
    names: Arc<Names>,
    by_name: HashMap<String, Vec<Arc<Source>>>,
}

impl Tree {
    /// The folder as it is now. It is put together again only when a file has changed.
    fn open(root: &Path, version: i64) -> Arc<Tree> {
        let mut files = Vec::new();
        walk(&root.join("src"), "c", &mut files);
        let mut decls = cstruct::Decls::default();
        let mut headers = files.clone();
        for dir in HEADER_DIRS {
            walk(&root.join(dir), "h", &mut headers);
        }
        let mut last = LAST_TREE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(l) = last.as_ref() {
            if l.version == version && l.tree.root == root && l.files == headers {
                return l.tree.clone();
            }
        }
        let mut macros = FileMacros::default();
        let mut consts = Constants::default();
        for (f, stamp) in &headers {
            let decl = declarations(f, *stamp, version);
            if let (Ok((d, m, c)), Ok(rel)) = (decl, f.strip_prefix(root)) {
                if f.extension().is_some_and(|e| e == "h") {
                    macros.add(&m);
                }
                consts.add(&c);
                decls.add(&rel.to_string_lossy().replace('\\', "/"), d);
            }
        }
        let names = Arc::new(consts.names());
        let (set, macros) = (macros.stamp() ^ names.stamp(), Arc::new(macros));
        let mut by_name: HashMap<String, Vec<Arc<Source>>> = HashMap::new();
        // a file that isn't UTF-8 can't be edited safely, so its tables count as not there
        for src in files
            .iter()
            .filter_map(|(f, s)| source(f, *s, version, (&macros, &names, set)).ok())
        {
            for name in src.text.names() {
                by_name
                    .entry(name.to_string())
                    .or_default()
                    .push(src.clone());
            }
        }
        let tree = Arc::new(Tree {
            root: root.to_path_buf(),
            decls,
            names,
            by_name,
        });
        *last = Some(LastTree {
            version,
            files: headers,
            tree: tree.clone(),
        });
        tree
    }

    /// The number type the source gives a table, by its own name or another one for it.
    fn number_type(&self, src: &Source, name: &str) -> Option<&'static str> {
        src.text.number_type(name).or_else(|| {
            let ty = src.text.record_type(name)?;
            let none = HashMap::new();
            self.decls
                .number(&ty, &self.rel(src), &none)
                .map(|(t, _)| t)
        })
    }

    fn rel(&self, src: &Source) -> String {
        let file = src.path.strip_prefix(&self.root).unwrap_or(&src.path);
        file.to_string_lossy().replace('\\', "/")
    }

    /// Whether the folder declares a struct of the index, and the structs in it, the same way.
    fn same_struct(&self, ix: &SourceIndex, name: &str, file: &str) -> bool {
        let Some(s) = ix.structs.get(name) else {
            return false;
        };
        // a struct written inside another is part of that one's text
        let same = name.contains('#') || self.decls.text(name, file) == Some(s.text.as_str());
        let mut inner = s.fields.iter().filter(|f| ix.structs.contains_key(&f.ty));
        same && inner.all(|f| self.same_struct(ix, &f.ty, file))
    }

    /// The file defining the table: the one the index names, or the only one that has it.
    fn find(&self, sym: &Symbol) -> Option<&Arc<Source>> {
        let v = self.by_name.get(&sym.name)?;
        let named = sym.file.as_ref().map(|f| self.root.join(f));
        let exact = v.iter().find(|s| named.as_ref() == Some(&s.path));
        exact.or(if v.len() == 1 { v.first() } else { None })
    }
}

/// The files below a folder, with what tells whether one has changed. The folder's own
/// listing has both, which is much faster than asking for each file.
fn walk(dir: &Path, ext: &str, out: &mut Vec<(PathBuf, Stamp)>) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    let mut all: Vec<_> = rd.flatten().collect();
    all.sort_by_key(|e| e.path());
    for e in all {
        let p = e.path();
        let linked = e.file_type().is_ok_and(|t| t.is_symlink());
        let m = if linked {
            fs::metadata(&p)
        } else {
            e.metadata()
        };
        let Ok(m) = m else { continue };
        if m.is_dir() {
            walk(&p, ext, out);
        } else if p.extension().is_some_and(|x| x == ext) {
            out.push((p, (m.modified().ok(), m.len())));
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
    /// The sets of names the source writes each column with.
    names: BTreeMap<String, Vec<usize>>,
    /// The values written as a number, in a column that has names.
    plain: Vec<usize>,
}

impl Kind {
    /// The names of some sets as choices for a cell of this kind, one for each number.
    fn choices(self, groups: &[Vec<(String, i64)>], sets: &[usize]) -> Vec<Choice> {
        let Kind::Num(num) = self else {
            return Vec::new();
        };
        let mut out: Vec<Choice> = Vec::new();
        for group in sets.iter().filter_map(|&g| groups.get(g)) {
            let among: Vec<&str> = group.iter().map(|(n, _)| n.as_str()).collect();
            for (name, v) in group {
                let v = *v as f64;
                // through the stored form: -1 in a u8 table is 255
                let mut b = [0; 8];
                let b = &mut b[..num.size()];
                num.write(v, b);
                let value = num.read(b);
                let fits = value == v || (v < 0.0 && value - v == 256f64.powi(b.len() as i32));
                if fits && out.iter().all(|c| c.value != value) {
                    out.push(Choice {
                        value,
                        name: name.clone(),
                        label: cnames::readable(name, &among),
                    });
                }
            }
        }
        out
    }
}

/// The game's tables of values.
pub struct Values<'a> {
    game: &'a Game,
    layout: &'a Layout,
    ix: Arc<SourceIndex>,
    /// The executables. A decomp folder's are the originals from the disc.
    bins: Vec<Binary>,
    tree: Option<Arc<Tree>>,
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
            // an edited value isn't what the source wrote any more
            let plain = s.sym.plain.iter().copied();
            let plain = plain.filter(|&i| now.get(i) == original.get(i)).collect();
            return Ok(Cells {
                now,
                original,
                locked: Vec::new(),
                why_not,
                shared: BTreeMap::new(),
                names: s.sym.names.clone(),
                plain,
            });
        };
        Ok(from_source(tree, &self.ix, s, now))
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
                "game values can only be shown for a retail copy of the game whose code is the \
                 original",
            );
        }
        Ok(())
    }

    fn choices(&self, s: &Spec<'_>, n: &Cells) -> Lists {
        if n.names.is_empty() {
            return (Vec::new(), Vec::new());
        }
        let groups = match &self.tree {
            Some(t) => &t.names.groups,
            None => &self.ix.names,
        };
        name_lists(groups, s, n)
    }

    pub fn table(&self, key: &str) -> Result<Table> {
        self.check()?;
        let s = find(&self.ix, key)?;
        let n = self.read(&s)?;
        let changed = differs(&s, &n);
        let json = |v: &[Val]| v.iter().map(Val::json).collect();
        let room = |v: &Val| match v {
            Val::Text(b) => ctext::room(b),
            Val::Num(_) => 0,
        };
        let has_text = n.original.iter().any(|v| matches!(v, Val::Text(_)));
        let (rows, cols) = s.labels();
        let c = s.curated;
        let (choices, choose) = self.choices(&s, &n);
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
            room: if has_text {
                n.original.iter().map(room).collect()
            } else {
                Vec::new()
            },
            choices,
            choose,
            plain: n.plain,
            locked: n.locked,
            editable: n.why_not.is_none(),
            why_not: n.why_not,
            shared_count: shared.values().copied().max().unwrap_or(0),
            shared: shared.into_keys().collect(),
            by: s.sym.uses.clone(),
            by_total: s.sym.uses_total,
        })
    }

    /// The numbers of the table that the decomp calls `name`, or None when this game has none.
    pub fn numbers(&self, name: &str) -> Option<Vec<f64>> {
        let s = all_specs(&self.ix).find(|s| self.ok && s.sym.name == name)?;
        let number = |v: &Val| match v {
            Val::Num(n) => Some(*n),
            Val::Text(_) => None,
        };
        self.read(&s).ok()?.now.iter().map(number).collect()
    }

    /// Writes new values in the given cells.
    pub fn save(&self, key: &str, changes: &BTreeMap<usize, Change>) -> Result<()> {
        self.check()?;
        let s = find(&self.ix, key)?;
        let n = self.read(&s)?;
        if let Some(w) = n.why_not {
            return edit_error(w);
        }
        let (choices, choose) = self.choices(&s, &n);
        let mut edits = Vec::new();
        // the names picked, for the source
        let mut picked: HashMap<usize, String> = HashMap::new();
        for (&i, c) in changes {
            if i >= n.now.len() || n.locked.contains(&i) {
                return edit_error(format!(
                    "value {} of {} can't be changed",
                    i + 1,
                    s.sym.name
                ));
            }
            let list = choose.get(i).copied().flatten().map(|l| &choices[l]);
            let name = match (s.kind(i), c, list) {
                (Kind::Num(_), Change::Text(t), Some(l)) => l.iter().find(|c| c.name == *t),
                _ => None,
            };
            let number = name.map(|c| Change::Num(c.value));
            if let Some(c) = name {
                picked.insert(i, c.name.clone());
            }
            let v = match s.kind(i).take(number.as_ref().unwrap_or(c), &n.original[i]) {
                Ok(v) => v,
                Err(why) => return edit_error(why),
            };
            if !s.kind(i).same(&n.now[i], &v) {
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
                match (v, s.kind(i)) {
                    (Val::Num(v), Kind::Num(n)) => {
                        numbers.push((i, v, (n == Num::F32, n.is_float()), picked.remove(&i)));
                    }
                    (Val::Text(b), _) => texts.push((i, b)),
                    _ => {}
                }
            }
            let cells = written_cells(&s, src)?;
            let out = src
                .text
                .write_cells(&s.sym.name, &cells, &numbers, &texts)?;
            let tmp = src.path.with_extension("c.tmp");
            fs::write(&tmp, out)?;
            fs::rename(&tmp, &src.path)?;
            return Ok(());
        }
        let now = self.bytes(&s)?;
        let mut new = now.to_vec();
        for (i, v) in edits {
            let to = &mut new[s.at(i)];
            match (s.kind(i), v) {
                (Kind::Num(n), Val::Num(v)) => n.write(v, to),
                (_, Val::Text(b)) => to.copy_from_slice(&b),
                _ => {}
            }
        }
        Editor::new(self.game)?.write_values(&s.address(), now, &new)
    }

    /// The name people know a table by.
    pub fn title(&self, key: &str) -> Result<String> {
        let s = find(&self.ix, key)?;
        let title = s.curated.map(|c| c.title.clone());
        Ok(title.unwrap_or_else(|| s.sym.name.clone()))
    }

    /// The source file a decomp folder has the table in. None for an extracted game.
    pub fn source_of(&self, key: &str) -> Result<Option<PathBuf>> {
        let s = find(&self.ix, key)?;
        let src = self.tree.as_ref().and_then(|t| t.find(s.sym));
        Ok(src.map(|f| f.path.clone()))
    }

    /// A table's bytes in an extracted game's code.
    pub fn raw(&self, key: &str) -> Result<Vec<u8>> {
        self.check()?;
        Ok(self.bytes(&find(&self.ix, key)?)?.to_vec())
    }

    /// Writes what [`Values::raw`] read.
    pub fn set_raw(&self, key: &str, new: &[u8]) -> Result<()> {
        self.check()?;
        let s = find(&self.ix, key)?;
        Editor::new(self.game)?.write_values(&s.address(), self.bytes(&s)?, new)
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
        let (choices, choose) = self.choices(&s, &n);
        let name = |i: usize| {
            let c = named(&choices, &choose, i, &n.original[i])?;
            (!s.sym.plain.contains(&i)).then(|| c.name.clone())
        };
        let back = (0..n.now.len())
            .filter(|i| !n.locked.contains(i))
            .map(|i| {
                let c = match &n.original[i] {
                    Val::Num(_) if name(i).is_some() => Change::Text(name(i).unwrap_or_default()),
                    Val::Num(v) => Change::Num(*v),
                    Val::Text(b) => Change::Text(ctext::show(b)),
                };
                (i, c)
            })
            .collect();
        self.save(key, &back)
    }
}

/// What the source writes for each cell.
fn written_cells(s: &Spec<'_>, src: &Source) -> Result<Vec<Cell>> {
    let Some(shape) = &s.shape else {
        return src.text.read(&s.sym.name, &s.dims);
    };
    let all = src.text.read_records(&s.sym.name, &s.dims, shape)?;
    let per = all.len() / s.elements();
    let pick = |i: usize| all[i / s.fields.len() * per + s.field(i).index].clone();
    Ok((0..s.count()).map(pick).collect())
}

/// A table's cells as the source writes them. `now` is what the original holds.
fn from_source(tree: &Tree, ix: &SourceIndex, s: &Spec<'_>, now: Vec<Val>) -> Cells {
    // the disc's executables hold the original; the source holds what will be built
    let mut out = Cells {
        now: now.clone(),
        original: now,
        locked: Vec::new(),
        why_not: None,
        shared: BTreeMap::new(),
        names: BTreeMap::new(),
        plain: Vec::new(),
    };
    let Some(src) = tree.find(s.sym) else {
        out.why_not = Some(
            "This folder's source doesn't define this table, or defines it more than once, \
             so it can't be changed here."
                .into(),
        );
        return out;
    };
    // a folder made from another commit can store the same bytes as another type, and
    // its numbers then mean something else
    if s.sym.ty.is_some() && tree.number_type(src, &s.sym.name) != s.sym.ty.as_deref() {
        out.why_not = Some(
            "This folder's source is from another version of the decomp and writes this \
             table in another form, so it can't be changed here."
                .into(),
        );
        return out;
    }
    if let (Some(name), Some(_)) = (&s.sym.record, &s.shape) {
        let file = tree.rel(src);
        let here = src.text.record_type(&s.sym.name);
        let here = here.and_then(|n| tree.decls.behind(&n, &file));
        let bare = name.split('@').next();
        if here.as_deref() != bare || !tree.same_struct(ix, name, &file) {
            out.why_not = Some(
                "This folder's source declares this table's struct in another way than the \
                 decomp the editor knows, so it can't be changed here."
                    .into(),
            );
            return out;
        }
    }
    let cells = match written_cells(s, src) {
        Ok(c) => c,
        Err(e) => {
            out.why_not = Some(format!("This table can't be changed here: {e}."));
            return out;
        }
    };
    // one macro or string can stand for many elements, and then what follows it isn't
    // where it seems to be. The table comes up short in that case.
    let plain = match s.kind(0) {
        _ if s.shape.is_some() => "The source doesn't write this table's values out.",
        Kind::Num(_) => "The source doesn't write this table as plain numbers.",
        Kind::Text(_) => "The source doesn't write this table as plain text.",
    };
    let fits = |(i, c): (usize, &Cell)| match (s.kind(i), c) {
        (_, Cell::Missing) | (Kind::Num(_), Cell::Number(_) | Cell::Name(_)) => true,
        (Kind::Text(n), Cell::Text(_, b)) => b.len() <= n,
        _ => false,
    };
    // reading a struct already allows for macros
    let sure = s.shape.is_some() || cells.iter().enumerate().all(fits);
    if !sure && cells.contains(&Cell::Missing) {
        out.why_not = Some(plain.into());
        return out;
    }
    // the names it had at first, so a column keeps its list when its last name goes
    for (column, sets) in &s.sym.names {
        let here = sets.iter().filter_map(|&g| {
            let mut names = ix.names.get(g)?.iter();
            names.find_map(|(n, _)| tree.names.group(n))
        });
        out.names.insert(column.clone(), here.collect());
    }
    for (i, c) in cells.iter().enumerate() {
        if let Cell::Name(l) = c {
            if let Some(g) = tree.names.group(&l.text) {
                let sets = out.names.entry(s.column(i)).or_default();
                if !sets.contains(&g) {
                    sets.push(g);
                }
            }
        }
        if let Cell::Number(Literal { at, .. })
        | Cell::Name(Literal { at, .. })
        | Cell::Text(at, _) = c
        {
            for word in src.text.shared(at.start) {
                *out.shared.entry(word).or_default() += 1;
            }
        }
        let kind = s.kind(i);
        let mut b = vec![0; kind.size()];
        match (kind, c) {
            (Kind::Num(n), Cell::Number(l) | Cell::Name(l)) => {
                // through the stored form: 0xFFFFFFFF in an s32 table is -1
                n.write(l.value, &mut b);
                out.now[i] = kind.read(&b);
            }
            (Kind::Text(n), Cell::Text(_, t)) if t.len() <= n => {
                b[..t.len()].copy_from_slice(t);
                out.now[i] = kind.read(&b);
            }
            (_, Cell::Missing) => {
                out.now[i] = kind.read(&b);
                out.locked.push(i);
            }
            _ => out.locked.push(i),
        }
    }
    if out.locked.len() == cells.len() {
        out.why_not = Some(plain.into());
    }
    if !out.names.is_empty() {
        out.plain = (0..cells.len())
            .filter(|&i| {
                matches!(cells[i], Cell::Number(_)) && out.names.contains_key(&s.column(i))
            })
            .collect();
    }
    out
}

/// The lists of names the cells of a table can choose from, and which each cell has.
type Lists = (Vec<Vec<Choice>>, Vec<Option<usize>>);

fn name_lists(groups: &[Vec<(String, i64)>], s: &Spec<'_>, n: &Cells) -> Lists {
    let mut lists: Vec<Vec<Choice>> = Vec::new();
    if n.names.is_empty() {
        return (lists, Vec::new());
    }
    let mut known: HashMap<String, Option<usize>> = HashMap::new();
    let choose = (0..n.now.len())
        .map(|i| {
            let column = s.column(i);
            let sets = n.names.get(&column)?;
            *known.entry(column).or_insert_with(|| {
                let list = s.kind(i).choices(groups, sets);
                let at = lists.iter().position(|l| *l == list);
                (!list.is_empty()).then(|| {
                    at.unwrap_or_else(|| {
                        lists.push(list);
                        lists.len() - 1
                    })
                })
            })
        })
        .collect();
    (lists, choose)
}

/// The name in cell `i`'s list for a value.
fn named<'a>(
    choices: &'a [Vec<Choice>],
    choose: &[Option<usize>],
    i: usize,
    v: &Val,
) -> Option<&'a Choice> {
    let list = &choices[(*choose.get(i)?)?];
    list.iter().find(|c| Val::Num(c.value) == *v)
}

type NameSets = Vec<Vec<(String, i64)>>;

/// How a decomp folder's source writes a table: what goes in the index as `written`, `names`
/// and `plain`.
#[derive(Default)]
pub(crate) struct Written {
    pub written: bool,
    pub names: BTreeMap<String, Vec<usize>>,
    pub plain: Vec<usize>,
}

/// How a decomp folder's source writes each symbol of the index, and the sets of names it uses.
pub(crate) fn written(ix: &SourceIndex, root: &Path, version: i64) -> (Vec<Written>, NameSets) {
    let tree = Tree::open(root, version);
    let mut kept: Vec<usize> = Vec::new();
    let mut one = |sym| {
        let Some(s) = spec(ix, sym) else {
            return Written::default();
        };
        let blank = s.decode(&vec![0; s.bytes()]);
        let mut c = from_source(&tree, ix, &s, blank);
        let (choices, choose) = name_lists(&tree.names.groups, &s, &c);
        c.plain
            .retain(|&i| named(&choices, &choose, i, &c.now[i]).is_some());
        // only the sets in use go in the index, with numbers of their own
        for g in c.names.values_mut().flatten() {
            let at = kept.iter().position(|k| k == g);
            *g = at.unwrap_or_else(|| {
                kept.push(*g);
                kept.len() - 1
            });
        }
        Written {
            written: c.why_not.is_none(),
            names: c.names,
            plain: c.plain,
        }
    };
    let found = ix.symbols.iter().map(&mut one).collect();
    let sets = kept.iter().map(|&g| tree.names.groups[g].clone()).collect();
    (found, sets)
}

fn differs(s: &Spec<'_>, n: &Cells) -> bool {
    n.now
        .iter()
        .zip(&n.original)
        .enumerate()
        .any(|(i, (a, b))| !s.kind(i).same(a, b))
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
        let none = SourceIndex {
            names: Vec::new(),
            commit: String::new(),
            symbols: Vec::new(),
            structs: Default::default(),
        };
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
        let s = spec(&none, &names).unwrap();
        assert_eq!((s.count(), s.bytes()), (2, 8));
        assert_eq!(s.info(false).dims, [2, 4]);
        assert_eq!(s.labels().0, ["0", "1"]);
        let v = s.decode(b"ON\0\0OFF\0");
        assert_eq!(v[1].json(), "OFF");
        let take = |t: &str| s.kind(0).take(&Change::Text(t.into()), &v[0]);
        assert_eq!(take("MIX"), Ok(Val::Text(b"MIX\0".to_vec())));
        assert!(take("LONG").is_err());
        assert!(s.kind(0).take(&Change::Num(1.0), &v[0]).is_err());

        let title = sym(&[4], 4);
        let s = spec(&none, &title).unwrap();
        assert_eq!((s.count(), s.labels().0), (1, vec![String::new()]));
        let letter = sym(&[], 1);
        assert_eq!(spec(&none, &letter).unwrap().ty, "s8");
    }

    #[test]
    fn columns_pick_from_the_names_they_use() {
        let root = std::env::temp_dir().join(format!("mssb_names_{}", std::process::id()));
        fs::create_dir_all(root.join("src")).unwrap();
        let text = "enum Who { WHO_NONE = -1, WHO_MARIO, WHO_LUIGI };\n\
                    u8 pairs[2][2] = { { WHO_LUIGI, 1 }, { 0, 7 } };\n";
        fs::write(root.join("src/a.c"), text).unwrap();
        let sym = Symbol {
            module: "main".into(),
            section: ".data".into(),
            name: "pairs".into(),
            size: 4,
            ty: Some("u8".into()),
            dims: vec![2, 2],
            ..Default::default()
        };
        let mut ix = SourceIndex {
            commit: String::new(),
            symbols: vec![sym],
            structs: Default::default(),
            names: Vec::new(),
        };
        let (found, names) = written(&ix, &root, 3);
        ix.names = names;
        ix.symbols[0].names = found[0].names.clone();
        // the 0 stays a number, although WHO_MARIO is 0. The second column has no names
        assert_eq!((found[0].written, &found[0].plain), (true, &vec![2]));

        // the list stays when no name is left
        fs::write(root.join("src/a.c"), text.replace("WHO_LUIGI, 1", "5, 1")).unwrap();
        let tree = Tree::open(&root, 3);
        let s = spec(&ix, &ix.symbols[0]).unwrap();
        let n = from_source(&tree, &ix, &s, s.decode(&[1, 1, 0, 7]));
        assert_eq!((&n.now[0], &n.plain), (&Val::Num(5.0), &vec![0, 2]));
        let (lists, choose) = name_lists(&tree.names.groups, &s, &n);
        assert_eq!(choose, [Some(0), None, Some(0), None]);
        let shown: Vec<_> = lists[0]
            .iter()
            .map(|c| (c.label.as_str(), c.value))
            .collect();
        // -1 is 255 in a u8
        assert_eq!(shown, [("None", 255.0), ("Mario", 0.0), ("Luigi", 1.0)]);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn labelled_tables_match_the_source_index() {
        for key in srcindex::VERSIONS {
            let p = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join(format!("../../index/source_{key}.json"));
            let ix: SourceIndex = serde_json::from_str(&fs::read_to_string(p).unwrap()).unwrap();
            for c in CURATED.iter() {
                let mut all = ix.symbols.iter();
                let Some(sym) = all.find(|s| s.name == c.name && s.module == c.module) else {
                    // the European release works it out from the frame rate
                    assert_eq!((key, &c.name[..]), ("GYQP01", "practiceModelAnimSpeed"));
                    continue;
                };
                let s = spec(&ix, sym).unwrap_or_else(|| panic!("{} has no type", c.name));
                let (rows, cols) = s.labels();
                assert_eq!(rows.len() * cols.len(), s.count(), "{}", c.name);
                // the headings are written for the American tables' shapes
                let rates = sym.rate.map_or(1, |_| RATES.len());
                for (l, n) in [(&c.rows, rows.len() / rates), (&c.cols, cols.len())] {
                    if let Labels::List(v) = l {
                        assert!(
                            v.len() == n || (n < v.len() && (key != "GYQE01" || s.ty == "char")),
                            "{}",
                            c.name
                        );
                    }
                }
            }
        }
    }
}
