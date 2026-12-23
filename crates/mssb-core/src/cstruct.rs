//! The structs of the decomp's C: what fields each has, and where they are.
//!
//! [`Decls`] collects the `struct`, `union`, `enum` and `typedef` declarations of the source.
//! [`Decls::layout`] works out one struct's fields the way the compiler places them. A struct
//! it isn't sure about (a bit field, an alignment attribute, a type it can't find) has no
//! layout, and its tables stay out of the editor.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::srcindex::{canonical_type, dimension, type_size};

/// What a pointer is called where a number's type goes.
pub const POINTER: &str = "ptr";

/// One struct or union, as the index keeps it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Struct {
    pub size: u64,
    pub align: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub union: bool,
    pub fields: Vec<Field>,
    /// The declaration, to tell whether a folder still has the same one.
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Field {
    /// Empty for a struct or union without a name inside another.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// A number type, `char`, [`POINTER`], or the name of a struct in the index.
    pub ty: String,
    pub at: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dims: Vec<usize>,
}

/// Structs by name. A name two files use for different things is `name@file`.
pub type Structs = BTreeMap<String, Struct>;

/// One value inside a struct.
#[derive(Debug, Clone, PartialEq)]
pub struct Leaf {
    /// `pos.x`, `bonus[2]`.
    pub name: String,
    pub ty: String,
    pub at: u64,
    /// The bytes of a string, for a `char` array.
    pub text: Option<usize>,
}

/// How values are nested, for reading an initializer.
#[derive(Debug, Clone, PartialEq)]
pub enum Shape {
    Value { text: bool },
    List(Vec<Shape>),
}

/// More values than this in one struct is a buffer and not a table.
const MAX_LEAVES: usize = 2000;

/// The values of a struct in order, and how they nest. A union counts as its first member,
/// the one an initializer sets.
pub fn leaves(structs: &Structs, name: &str) -> Option<(Vec<Leaf>, Shape)> {
    let mut out = Vec::new();
    let shape = walk(structs, name, "", 0, 0, &mut out)?;
    (!out.is_empty()).then_some((out, shape))
}

fn walk(
    structs: &Structs,
    name: &str,
    path: &str,
    at: u64,
    depth: usize,
    out: &mut Vec<Leaf>,
) -> Option<Shape> {
    let s = structs.get(name).filter(|_| depth < 16)?;
    let used = if s.union { 1 } else { s.fields.len() };
    let mut items = Vec::new();
    for f in s.fields.iter().take(used) {
        let path = match (path.is_empty(), f.name.is_empty()) {
            (_, true) => path.to_string(),
            (true, _) => f.name.clone(),
            _ => format!("{path}.{}", f.name),
        };
        items.push(spread(structs, f, &f.dims, &path, at + f.at, depth, out)?);
    }
    Some(Shape::List(items))
}

fn spread(
    structs: &Structs,
    f: &Field,
    dims: &[usize],
    path: &str,
    at: u64,
    depth: usize,
    out: &mut Vec<Leaf>,
) -> Option<Shape> {
    if out.len() > MAX_LEAVES {
        return None;
    }
    let number = f.ty == POINTER || canonical_type(&[&f.ty], false).is_some();
    let text = f.ty == "char" && dims.len() == 1;
    if text || (number && dims.is_empty()) {
        out.push(Leaf {
            name: path.to_string(),
            ty: f.ty.clone(),
            at,
            text: text.then(|| dims[0]),
        });
        return Some(Shape::Value { text });
    }
    let Some((n, rest)) = dims.split_first() else {
        return walk(structs, &f.ty, path, at, depth + 1, out);
    };
    let one = if number {
        type_size(&f.ty)
    } else {
        structs.get(&f.ty)?.size
    };
    let step = one * rest.iter().product::<usize>() as u64;
    (0..*n)
        .map(|i| {
            let path = format!("{path}[{i}]");
            spread(structs, f, rest, &path, at + step * i as u64, depth, out)
        })
        .collect::<Option<Vec<_>>>()
        .map(Shape::List)
}

/// A type as a declaration writes it.
#[derive(Debug, Clone, PartialEq)]
enum Base {
    /// `s16`, `VecXYZ`, `struct Foo`.
    Named(String),
    Pointer,
    Body(Box<Body>),
}

#[derive(Debug, Clone, PartialEq)]
struct Body {
    union: bool,
    members: Vec<Member>,
}

#[derive(Debug, Clone, PartialEq)]
struct Member {
    name: String,
    base: Base,
    dims: Vec<String>,
}

/// What a name stands for. The text is the declaration's words.
#[derive(Debug, Clone, PartialEq)]
struct Decl {
    member: Member,
    text: String,
}

/// The declarations of one file, by name. None is one that can't be laid out.
#[derive(Debug, Clone, Default)]
pub struct FileDecls(HashMap<String, Option<Decl>>);

impl FileDecls {
    /// `code` has its comments and strings blanked, and is as one release sees it.
    pub fn scan(code: &[u8]) -> FileDecls {
        let mut out = FileDecls::default();
        let toks = tokens(code);
        let mut p = Parser { toks: &toks, i: 0 };
        while p.i < toks.len() {
            if p.linkage() || p.take("}") {
                continue;
            }
            let start = p.i;
            let typedef = p.take("typedef");
            let tagged = matches!(p.peek(), Some("struct" | "union" | "enum"));
            if !typedef && !tagged {
                p.skip();
                continue;
            }
            if p.declaration(typedef, &mut out, start).is_none() {
                p.i = start;
                p.give_up(&mut out);
            }
        }
        out
    }

    fn add(&mut self, name: String, d: Option<Decl>) {
        // two different declarations in one file: stay clear of both
        self.0
            .entry(name)
            .and_modify(|e| {
                if *e != d {
                    *e = None;
                }
            })
            .or_insert(d);
    }
}

fn tokens(code: &[u8]) -> Vec<&str> {
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let mut out = Vec::new();
    let mut i = 0;
    let mut line_start = true;
    while i < code.len() {
        let c = code[i];
        if c == b'\n' {
            line_start = true;
            i += 1;
        } else if c.is_ascii_whitespace() {
            i += 1;
        } else if c == b'#' && line_start {
            // a preprocessor line, with the lines it goes on to
            let mut last = c;
            while i < code.len() && !(code[i] == b'\n' && last != b'\\') {
                if !matches!(code[i], b' ' | b'\r') {
                    last = code[i];
                }
                i += 1;
            }
        } else {
            line_start = false;
            let start = i;
            i += 1;
            if word(c) {
                while i < code.len() && word(code[i]) {
                    i += 1;
                }
            }
            if let Ok(t) = std::str::from_utf8(&code[start..i]) {
                out.push(t);
            }
        }
    }
    out
}

struct Parser<'a> {
    toks: &'a [&'a str],
    i: usize,
}

fn is_name(t: &str) -> bool {
    t.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<&'a str> {
        self.toks.get(self.i).copied()
    }

    fn next(&mut self) -> Option<&'a str> {
        let t = self.peek();
        self.i += usize::from(t.is_some());
        t
    }

    fn take(&mut self, t: &str) -> bool {
        let yes = self.peek() == Some(t);
        self.i += usize::from(yes);
        yes
    }

    /// Into the braces of `extern "C" {`, which hold a header's declarations. The string is
    /// blanked to `SSS`.
    fn linkage(&mut self) -> bool {
        let yes = self.toks[self.i..].starts_with(&["extern", "SSS", "{"]);
        self.i += if yes { 3 } else { 0 };
        yes
    }

    /// Past the group that opens here.
    fn group(&mut self) {
        let mut depth = 0;
        while let Some(t) = self.next() {
            match t {
                "(" | "{" | "[" => depth += 1,
                ")" | "}" | "]" => depth -= 1,
                _ => {}
            }
            if depth <= 0 {
                return;
            }
        }
    }

    /// Past whatever starts here, up to the end of its statement or body.
    fn skip(&mut self) {
        while let Some(t) = self.peek() {
            match t {
                "{" => {
                    self.group();
                    // a function ends with its body, data with a semicolon
                    if self.peek() != Some(";") {
                        return;
                    }
                }
                "(" | "[" => self.group(),
                ";" => {
                    self.i += 1;
                    return;
                }
                _ => self.i += 1,
            }
        }
    }

    /// A declaration that can't be read: its names are known to have no layout.
    fn give_up(&mut self, out: &mut FileDecls) {
        let start = self.i;
        self.skip();
        // `typedef struct { .. } Name;`: skip stops after the body when a name follows
        if self.toks[start] == "typedef" && self.toks[self.i - 1] != ";" {
            self.skip();
        }
        let words = &self.toks[start..self.i];
        if words[0] == "typedef" {
            if let Some(last) = words.iter().rev().find(|t| is_name(t)) {
                out.add(last.to_string(), None);
            }
        }
        if let [kind, tag, "{", ..] | ["typedef", kind, tag, "{", ..] = words {
            out.add(format!("{kind} {tag}"), None);
        }
    }

    fn declaration(&mut self, typedef: bool, out: &mut FileDecls, start: usize) -> Option<()> {
        let (base, tag) = self.base()?;
        // `struct Foo x;` uses the tag and `struct Foo { .. }` declares it
        if let Some(tag) = tag.filter(|t| !matches!(&base, Base::Named(n) if n == t)) {
            let member = Member {
                name: String::new(),
                base: base.clone(),
                dims: Vec::new(),
            };
            let text = self.toks[start..self.i].join(" ");
            out.add(tag, Some(Decl { member, text }));
        }
        if !typedef {
            // a variable, a function, or just the declaration
            self.skip();
            return Some(());
        }
        loop {
            let member = self.declarator(&base)?;
            if member.name.is_empty() {
                return None;
            }
            let text = self.toks[start..self.i].join(" ");
            out.add(member.name.clone(), Some(Decl { member, text }));
            match self.next()? {
                "," => {}
                ";" => return Some(()),
                _ => return None,
            }
        }
    }

    /// The type a declaration starts with, and the tag it declares or names.
    fn base(&mut self) -> Option<(Base, Option<String>)> {
        while matches!(self.peek(), Some("const" | "volatile" | "static")) {
            self.i += 1;
        }
        let kind = self.peek()?;
        if matches!(kind, "struct" | "union" | "enum") {
            self.i += 1;
            let tag = self.peek().filter(|t| is_name(t));
            self.i += usize::from(tag.is_some());
            let tag = tag.map(|t| format!("{kind} {t}"));
            if self.peek() != Some("{") {
                return tag.map(|t| (Base::Named(t.clone()), Some(t)));
            }
            if kind == "enum" {
                self.group();
                // the game is built with every enum an int
                return Some((Base::Named("s32".into()), tag));
            }
            self.i += 1;
            let mut members = Vec::new();
            while !self.take("}") {
                self.members(&mut members)?;
            }
            let union = kind == "union";
            return Some((Base::Body(Box::new(Body { union, members })), tag));
        }
        // `E(s16, CHAR_ID)` is an enum kept in an s16
        if kind == "E" && self.toks.get(self.i + 1) == Some(&"(") {
            let stored = self.toks.get(self.i + 2)?.to_string();
            self.i += 1;
            self.group();
            return Some((Base::Named(stored), None));
        }
        let mut words = Vec::new();
        while let Some(t) = self.peek().filter(|t| is_name(t)) {
            let after = self.toks.get(self.i + 1).copied().unwrap_or("");
            // the last name is what is declared
            if !words.is_empty() && !is_name(after) && after != "*" {
                break;
            }
            self.i += 1;
            if !matches!(t, "const" | "volatile") {
                words.push(t);
            }
        }
        (!words.is_empty()).then(|| (Base::Named(words.join(" ")), None))
    }

    fn members(&mut self, out: &mut Vec<Member>) -> Option<()> {
        let (base, _) = self.base()?;
        loop {
            let m = self.declarator(&base)?;
            // only a struct or union can go without a name
            if m.name.is_empty() && !matches!(m.base, Base::Body(_)) {
                return None;
            }
            out.push(m);
            match self.next()? {
                "," => {}
                ";" => return Some(()),
                // a bit field, or an attribute that moves it
                _ => return None,
            }
        }
    }

    fn declarator(&mut self, base: &Base) -> Option<Member> {
        let mut base = base.clone();
        while matches!(self.peek(), Some("*" | "const" | "volatile")) {
            if self.next() == Some("*") {
                base = Base::Pointer;
            }
        }
        let mut name = "";
        if self.peek() == Some("(") {
            // `void (*fn)(int)`
            let start = self.i;
            self.group();
            let inner = &self.toks[start + 1..self.i - 1];
            if inner.first() != Some(&"*") || self.peek() != Some("(") || inner.contains(&"[") {
                return None;
            }
            name = inner.iter().find(|t| is_name(t))?;
            self.group();
            base = Base::Pointer;
        } else if let Some(t) = self.peek().filter(|t| is_name(t)) {
            name = t;
            self.i += 1;
        }
        let mut dims = Vec::new();
        while self.peek() == Some("[") {
            let start = self.i;
            self.group();
            dims.push(self.toks[start + 1..self.i - 1].join(" "));
        }
        Some(Member {
            name: name.to_string(),
            base,
            dims,
        })
    }
}

/// The declarations of a set of files.
#[derive(Default)]
pub struct Decls {
    files: Vec<(String, Arc<FileDecls>)>,
    /// The files declaring each name.
    by_name: HashMap<String, Vec<usize>>,
}

/// What the layouts of one file's types are worked out with.
struct Env<'a> {
    file: &'a str,
    consts: &'a HashMap<String, i64>,
    depth: usize,
}

impl Env<'_> {
    fn inside<'b>(&'b self, file: &'b str) -> Env<'b> {
        Env {
            file,
            consts: self.consts,
            depth: self.depth + 1,
        }
    }

    fn sizes(&self, dims: &[String]) -> Option<Vec<usize>> {
        dims.iter().map(|d| dimension(d, self.consts)).collect()
    }
}

impl Decls {
    pub fn add(&mut self, file: &str, decls: Arc<FileDecls>) {
        let at = self.files.len();
        for name in decls.0.keys() {
            self.by_name.entry(name.clone()).or_default().push(at);
        }
        self.files.push((file.to_string(), decls));
    }

    /// The declaration of `name` that `file` sees, the name it goes by in the index, and
    /// the file it is in.
    fn find(&self, name: &str, file: &str) -> Option<(&Decl, String, &str)> {
        let all = self.by_name.get(name)?;
        let get = |i: usize| self.files[i].1 .0.get(name);
        let own = all.iter().copied().find(|&i| self.files[i].0 == file);
        let at = own.or_else(|| {
            // a name another .c file keeps to itself isn't seen from here
            let mut seen = all.iter().copied();
            let mut seen = seen.by_ref().filter(|&i| self.files[i].0.ends_with(".h"));
            let first = seen.next()?;
            seen.all(|i| get(i) == get(first)).then_some(first)
        })?;
        let decl = get(at)?.as_ref()?;
        let from = self.files[at].0.as_str();
        let known = if all.iter().all(|&i| get(i) == get(at)) {
            name.to_string()
        } else {
            format!("{name}@{from}")
        };
        Some((decl, known, from))
    }

    /// The words of the declaration `file` sees for a struct of the index.
    pub fn text(&self, known: &str, file: &str) -> Option<&str> {
        let name = known.split('@').next().unwrap_or(known);
        self.find(name, file).map(|(d, _, _)| d.text.as_str())
    }

    /// The struct behind a name: `struct Foo` for `typedef struct Foo Foo;`.
    pub fn behind(&self, name: &str, file: &str) -> Option<String> {
        let (mut name, mut file) = (name.to_string(), file.to_string());
        for _ in 0..16 {
            let (decl, _, from) = self.find(&name, &file)?;
            match &decl.member.base {
                Base::Body(_) => return Some(name),
                Base::Named(n) => (name, file) = (n.clone(), from.to_string()),
                Base::Pointer => return None,
            }
        }
        None
    }

    /// Lays out the type `name` as `file` sees it, adding it and the structs in it to `out`.
    /// Gives the name it has there. None when it isn't a struct, or can't be laid out.
    pub fn layout(
        &self,
        name: &str,
        file: &str,
        consts: &HashMap<String, i64>,
        out: &mut Structs,
    ) -> Option<String> {
        let mut new = out.clone();
        let env = Env {
            file,
            consts,
            depth: 0,
        };
        let (ty, dims) = self.settle(name, &env, &mut new)?;
        if !dims.is_empty() || !new.contains_key(&ty) {
            return None;
        }
        *out = new;
        Some(ty)
    }

    /// A name for a number type (`GXCullMode`, `Mtx`), as that type and the dimensions the
    /// name brings with it.
    pub fn number(
        &self,
        name: &str,
        file: &str,
        consts: &HashMap<String, i64>,
    ) -> Option<(&'static str, Vec<usize>)> {
        let env = Env {
            file,
            consts,
            depth: 0,
        };
        let (ty, dims) = self.settle(name, &env, &mut Structs::new())?;
        canonical_type(&[&ty], false).map(|t| (t, dims))
    }

    /// A named type as a number type, a pointer or a laid out struct, with its dimensions.
    fn settle(&self, name: &str, env: &Env, out: &mut Structs) -> Option<(String, Vec<usize>)> {
        if env.depth > 16 {
            return None;
        }
        let words: Vec<&str> = name.split(' ').collect();
        if let [kind, _] = words.as_slice() {
            // `enum Foo x;` is an int even where Foo is only declared
            if *kind == "enum" {
                return Some(("s32".to_string(), Vec::new()));
            }
        }
        if let Some(n) = canonical_type(&words, false) {
            return Some((n.to_string(), Vec::new()));
        }
        let (decl, known, from) = self.find(name, env.file)?;
        if out.contains_key(&known) {
            return Some((known, Vec::new()));
        }
        let m = &decl.member;
        let mut dims = env.sizes(&m.dims)?;
        match &m.base {
            Base::Pointer => Some((POINTER.to_string(), dims)),
            Base::Named(n) => {
                let (ty, more) = self.settle(n, &env.inside(from), out)?;
                dims.extend(more);
                Some((ty, dims))
            }
            Base::Body(b) => {
                self.body(b, &known, &decl.text, &env.inside(from), out)?;
                Some((known, dims))
            }
        }
    }

    fn body(&self, b: &Body, known: &str, text: &str, env: &Env, out: &mut Structs) -> Option<()> {
        let (mut fields, mut size, mut align) = (Vec::new(), 0u64, 1u64);
        for (i, m) in b.members.iter().enumerate() {
            let mut dims = env.sizes(&m.dims)?;
            let ty = match &m.base {
                Base::Pointer => POINTER.to_string(),
                Base::Named(n) => {
                    let (ty, more) = self.settle(n, env, out)?;
                    dims.extend(more);
                    ty
                }
                Base::Body(inner) => {
                    let own = format!("{known}#{i}");
                    self.body(inner, &own, "", env, out)?;
                    own
                }
            };
            let (one, fit) = match out.get(&ty) {
                Some(s) => (s.size, s.align),
                None => (type_size(&ty), type_size(&ty)),
            };
            let bytes = one.checked_mul(dims.iter().product::<usize>() as u64)?;
            let at = if b.union {
                0
            } else {
                size.next_multiple_of(fit)
            };
            size = size.max(at + bytes);
            align = align.max(fit);
            fields.push(Field {
                name: m.name.clone(),
                ty,
                at,
                dims,
            });
        }
        if fields.is_empty() {
            return None;
        }
        out.insert(
            known.to_string(),
            Struct {
                size: size.next_multiple_of(align),
                align,
                union: b.union,
                fields,
                text: text.to_string(),
            },
        );
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ctable::blank;

    fn decls(files: &[(&str, &str)]) -> Decls {
        let mut d = Decls::default();
        for (name, text) in files {
            d.add(name, FileDecls::scan(&blank(text)).into());
        }
        d
    }

    fn list(d: &Decls, name: &str, file: &str) -> Option<(u64, Vec<(String, u64)>)> {
        let mut out = Structs::new();
        let consts = HashMap::from([("ROWS".to_string(), 2)]);
        let ty = d.layout(name, file, &consts, &mut out)?;
        let (l, _) = leaves(&out, &ty)?;
        let l = l.into_iter().map(|l| (l.name, l.at)).collect();
        Some((out[&ty].size, l))
    }

    #[test]
    fn fields_are_placed_as_the_compiler_places_them() {
        let d = decls(&[(
            "a.h",
            "#define X struct { \\\n    int\nextern \"C\" {\ntypedef struct _Vec { f32 x, y; } V2;\n}\n\
             typedef enum { A, B } Kind;\ntypedef f32 Pair[2];\n\
             typedef struct Row {\n    /* 0x0 */ u8 id; // s16 no;\n    s16 n[ROWS];\n    V2 pos;\n\
             E(u8, Kind) k;\n    Kind full;\n    char *name;\n    void (*fn)(int, V2);\n\
             union { s32 whole; u8 part[4]; };\n    Pair p;\n    char tag[3];\n} Row;\n\
             s32 f(struct Row *r) { return 1; }\nstruct Tail { Row r[2]; f64 d; };\ntypedef struct Tail Alias;\n",
        )]);
        let (size, l) = list(&d, "Row", "x.c").unwrap();
        let l: Vec<_> = l.iter().map(|(n, at)| (n.as_str(), *at)).collect();
        assert_eq!(
            l,
            [
                ("id", 0),
                ("n[0]", 2),
                ("n[1]", 4),
                ("pos.x", 8),
                ("pos.y", 12),
                ("k", 16),
                ("full", 20),
                ("name", 24),
                ("fn", 28),
                ("whole", 32),
                ("p[0]", 36),
                ("p[1]", 40),
                ("tag", 44),
            ]
        );
        assert_eq!(size, 48);
        assert_eq!(list(&d, "struct Row", "x.c").unwrap().0, 48);
        assert_eq!(d.behind("Alias", "x.c").as_deref(), Some("struct Tail"));
        assert_eq!(d.behind("Row", "x.c").as_deref(), Some("Row"));
        let (size, l) = list(&d, "struct Tail", "x.c").unwrap();
        assert_eq!((size, l.last().unwrap().1), (104, 96));
        let number = |n| d.number(n, "x.c", &HashMap::new());
        assert_eq!(number("Kind"), Some(("s32", vec![])));
        assert_eq!(number("Pair"), Some(("f32", vec![2])));
        assert_eq!(number("V2"), None);
        assert_eq!(list(&d, "Kind", "x.c"), None);
        assert_eq!(list(&d, "Pair", "x.c"), None);
    }

    #[test]
    fn what_is_unclear_has_no_layout() {
        let d = decls(&[
            (
                "a.h",
                "typedef struct { u8 a : 4; } Bits;\ntypedef struct { Missing m; } Gap;\n\
                 typedef struct { u8 a[NOPE]; } Long;\ntypedef struct { Bits b; } Has;\n\
                 typedef struct { u8 a ATTRIBUTE_ALIGN(32); } Far;\ntypedef struct { u8 a; } Two;\n",
            ),
            ("b.h", "typedef struct { u16 a; } Two;"),
            (
                "mine.c",
                "typedef struct { u32 a; } Two;\ntypedef struct { u8 q; } Own;",
            ),
        ]);
        for n in ["Bits", "Gap", "Long", "Has", "Far", "Two", "Own", "Nowhere"] {
            assert_eq!(list(&d, n, "x.c"), None, "{n}");
        }
        // a file's own declaration counts there
        assert_eq!(list(&d, "Two", "mine.c").unwrap().0, 4);
        assert_eq!(list(&d, "Own", "mine.c").unwrap().0, 1);
        assert!(d.text("Two@mine.c", "mine.c").unwrap().contains("u32 a"));
    }
}
