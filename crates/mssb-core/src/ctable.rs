//! The numbers in a C table: where each one is written in the source, so one can be
//! changed without touching anything else in the file.
//!
//! A decomp folder builds the game from its C source, so that is where a changed value
//! has to go. This reads the initializer of `name[..] = { .. }` and gives every element
//! of the table the place of its literal. An element that is not a plain number (a name,
//! a sum) has no value here and can't be changed from the editor.
//!
//! The source is read as one release of the game (`cver`), so where the releases differ a
//! change goes to the one being edited. [`Source::shared`] says which others it reaches.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::OnceLock;

use crate::{ctext, cver, srcindex};
use anyhow::{bail, Result};

/// One written element.
#[derive(Debug, Clone, PartialEq)]
pub struct Literal {
    pub at: Range<usize>,
    pub value: f64,
    pub text: String,
}

/// What stands at an element's place.
#[derive(Debug, Clone, PartialEq)]
pub enum Cell {
    /// Left out of the initializer: C makes it 0.
    Missing,
    /// Something other than a plain number.
    Other,
    Number(Literal),
    /// String literals, with the bytes they stand for.
    Text(Range<usize>, Vec<u8>),
}

enum Node {
    Leaf(Range<usize>),
    List(Vec<Node>),
}

/// The source with comments blanked out and strings as a run of `S`, so neither can be taken
/// for code. It is byte for byte the same length.
pub(crate) fn blank(src: &str) -> Vec<u8> {
    let mut b = src.as_bytes().to_vec();
    let mut i = 0;
    while i < b.len() {
        let end = match (b[i], b.get(i + 1)) {
            (b'/', Some(b'/')) => (i..b.len()).find(|&k| b[k] == b'\n').unwrap_or(b.len()),
            (b'/', Some(b'*')) => src[i + 2..].find("*/").map_or(b.len(), |k| i + 2 + k + 2),
            (q @ (b'"' | b'\''), _) => {
                let mut k = i + 1;
                while k < b.len() && b[k] != q && b[k] != b'\n' {
                    k += if b[k] == b'\\' { 2 } else { 1 };
                }
                (k + 1).min(b.len())
            }
            _ => {
                i += 1;
                continue;
            }
        };
        let fill = if b[i] == b'/' { b' ' } else { b'S' };
        for c in &mut b[i..end] {
            if *c != b'\n' {
                *c = fill;
            }
        }
        i = end;
    }
    b
}

fn is_word(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

/// Where a name's type starts, where the name starts, and where its initializer starts.
type Place = (usize, usize, usize);

/// The names of the data a file defines, each with its place. A name
/// defined twice (under `#if` and `#else`) is left out: only the build knows which one counts.
fn definitions(code: &[u8]) -> HashMap<String, Place> {
    let mut out: HashMap<String, Option<Place>> = HashMap::new();
    let mut line = 0;
    while line < code.len() {
        let next = (line..code.len())
            .find(|&k| code[k] == b'\n')
            .map_or(code.len(), |k| k + 1);
        // a definition of data starts at the left margin
        if code[line].is_ascii_alphabetic() && !code[line..].starts_with(b"extern") {
            let stop = (line..code.len()).find(|&k| matches!(code[k], b'=' | b';' | b'{'));
            if let Some(eq) = stop.filter(|&k| code[k] == b'=') {
                if let Some((name, start)) = declared(code, line, eq) {
                    out.entry(name).and_modify(|e| *e = None).or_insert(Some((
                        line,
                        start,
                        eq + 1,
                    )));
                }
            }
        }
        line = next;
    }
    out.into_iter().filter_map(|(k, v)| Some((k, v?))).collect()
}

/// The name in `E(u8, CHAR_ID) name[3][2] =`: the last word before the brackets.
fn declared(code: &[u8], line: usize, eq: usize) -> Option<(String, usize)> {
    let mut end = eq;
    loop {
        while end > line && code[end - 1].is_ascii_whitespace() {
            end -= 1;
        }
        if end == line || code[end - 1] != b']' {
            break;
        }
        end = (line..end).rev().find(|&k| code[k] == b'[')?;
    }
    let start = (line..end).rev().take_while(|&k| is_word(code[k])).last()?;
    let name = std::str::from_utf8(&code[start..end]).ok()?;
    Some((name.to_string(), start))
}

/// Reads one element or `{ list }` at `i`; returns it and the position after it.
fn node(code: &[u8], mut i: usize) -> Result<(Node, usize)> {
    while i < code.len() && code[i].is_ascii_whitespace() {
        i += 1;
    }
    if code.get(i) == Some(&b'{') {
        let mut items = Vec::new();
        i += 1;
        loop {
            while i < code.len() && (code[i].is_ascii_whitespace() || code[i] == b',') {
                i += 1;
            }
            match code.get(i) {
                None => bail!("the table's list never ends"),
                Some(b'}') => return Ok((Node::List(items), i + 1)),
                Some(b'#') => bail!("the table has #if or #include lines in it"),
                Some(_) => {
                    let (n, next) = node(code, i)?;
                    items.push(n);
                    i = next;
                }
            }
        }
    }
    let start = i;
    let mut depth = 0;
    while i < code.len() {
        match code[i] {
            b'(' => depth += 1,
            b')' => depth -= 1,
            b',' | b'}' | b';' if depth <= 0 => break,
            b'#' => bail!("the table has #if or #include lines in it"),
            _ => {}
        }
        i += 1;
    }
    let mut end = i;
    while end > start && code[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    if end == start {
        bail!("the table's list could not be read");
    }
    Ok((Node::Leaf(start..end), i))
}

/// The value of a plain C number: `12`, `-0x1F`, `0.44f`.
fn number(t: &str) -> Option<f64> {
    let (neg, u) = match t.strip_prefix('-') {
        Some(r) => (true, r.trim_start()),
        None => (false, t),
    };
    let v = if let Some(h) = u.strip_prefix("0x").or_else(|| u.strip_prefix("0X")) {
        i64::from_str_radix(h.trim_end_matches(['u', 'U', 'l', 'L']), 16).ok()? as f64
    } else if u.contains(['.', 'e', 'E']) {
        // `f` makes it an f32: read it as one, so it compares equal with the game's bytes
        match u.strip_suffix(['f', 'F']) {
            Some(t) => t.parse::<f32>().ok()? as f64,
            None => u.parse::<f64>().ok()?,
        }
    } else if u.len() > 1 && u.starts_with('0') {
        return None; // octal: nobody means it, so leave it alone
    } else {
        u.trim_end_matches(['u', 'U', 'l', 'L'])
            .parse::<i64>()
            .ok()? as f64
    };
    Some(if neg { -v } else { v })
}

fn cell(src: &str, r: &Range<usize>) -> Cell {
    let text = &src[r.clone()];
    match number(text) {
        Some(value) => Cell::Number(Literal {
            at: r.clone(),
            value,
            text: text.to_string(),
        }),
        None => match ctext::from_c(text) {
            Some(b) => Cell::Text(r.clone(), b),
            None => Cell::Other,
        },
    }
}

/// Puts `items` into `out` (the elements of an array with `dims`), the way C fills an aggregate.
fn fill(src: &str, items: &[Node], dims: &[usize], out: &mut [Cell]) -> Result<()> {
    let step: usize = dims.iter().skip(1).product();
    let mut at = 0;
    for n in items {
        if at >= out.len() {
            break; // padding after the part we show
        }
        match n {
            Node::Leaf(r) => {
                out[at] = cell(src, r);
                at += 1;
            }
            Node::List(inner) if dims.len() > 1 => {
                if at % step != 0 {
                    bail!("the table mixes lists and loose numbers");
                }
                let end = (at + step).min(out.len());
                fill(src, inner, &dims[1..], &mut out[at..end])?;
                at += step;
            }
            Node::List(inner) => match inner.as_slice() {
                [Node::Leaf(r)] => {
                    out[at] = cell(src, r);
                    at += 1;
                }
                _ => bail!("the table has more levels than expected"),
            },
        }
    }
    Ok(())
}

fn depth(n: &Node) -> usize {
    match n {
        Node::Leaf(_) => 0,
        Node::List(v) => 1 + v.iter().map(depth).max().unwrap_or(0),
    }
}

/// A C file, ready to have its tables read.
pub struct Source {
    text: String,
    version: i64,
    code: Vec<u8>,
    defs: HashMap<String, Place>,
    /// The code as the other releases see it, made when first asked for.
    others: OnceLock<Vec<(&'static str, Vec<u8>)>>,
}

impl Source {
    /// `version` is the release to read it as (`cver::Build`).
    pub fn new(text: String, version: i64) -> Source {
        let code = blank(&cver::active(&text, version));
        let defs = definitions(&code);
        Source {
            text,
            version,
            code,
            defs,
            others: OnceLock::new(),
        }
    }

    /// The other releases that are built with what is written at `at`.
    pub fn shared(&self, at: usize) -> Vec<&'static str> {
        let others = self.others.get_or_init(|| {
            let rest = cver::BUILDS.iter().filter(|b| b.version != self.version);
            rest.map(|b| (b.word, blank(&cver::active(&self.text, b.version))))
                .collect()
        });
        let used = |code: &[u8]| code.get(at).is_some_and(|c| *c != b' ');
        let uses = others.iter().filter(|(_, code)| used(code));
        uses.map(|(word, _)| *word).collect()
    }

    /// The names of the data this file defines with a value.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.defs.keys().map(String::as_str)
    }

    /// The number type the file gives the table. None for a struct or a pointer.
    pub fn number_type(&self, name: &str) -> Option<&'static str> {
        let &(line, start, _) = self.defs.get(name)?;
        let before = std::str::from_utf8(&self.code[line..start]).ok()?;
        srcindex::number_type(before).map(|(ty, _)| ty)
    }

    /// The table's elements in order, `dims` giving its shape ([] for a single value).
    pub fn read(&self, name: &str, dims: &[usize]) -> Result<Vec<Cell>> {
        let Some(&(_, _, at)) = self.defs.get(name) else {
            bail!("{name} is not defined in this file");
        };
        let count = dims.iter().product::<usize>();
        let mut out = vec![Cell::Missing; count];
        let (mut root, _) = node(&self.code, at)?;
        // `[1, n]` is how a struct is shown as one row; a struct may also wrap the array it holds
        let shape: Vec<usize> = dims.iter().copied().skip_while(|&d| d == 1).collect();
        loop {
            match root {
                Node::List(mut v)
                    if depth_of(&v) >= shape.len().max(1) && !v.is_empty() && !self.strings(&v) =>
                {
                    root = v.swap_remove(0);
                }
                other => {
                    root = other;
                    break;
                }
            }
        }
        match &root {
            Node::Leaf(r) => out[0] = cell(&self.text, r),
            Node::List(v) => fill(&self.text, v, &shape, &mut out)?,
        }
        Ok(out)
    }

    /// Whether a list is strings in braces of their own: `{"A"}, {"B"}`.
    fn strings(&self, v: &[Node]) -> bool {
        let one = |n: &Node| match n {
            Node::List(v) => match v.as_slice() {
                [Node::Leaf(r)] => self.text[r.clone()].starts_with('"'),
                _ => false,
            },
            Node::Leaf(_) => false,
        };
        v.len() > 1 && v.iter().all(one)
    }

    /// The text with each `(element, value)` written in place of the number that was there.
    /// `kind` is (an f32 table, a float table).
    pub fn write(
        &self,
        name: &str,
        dims: &[usize],
        kind: (bool, bool),
        changes: &[(usize, f64)],
    ) -> Result<String> {
        let cells = self.read(name, dims)?;
        let mut edits = Vec::new();
        for &(i, v) in changes {
            match cells.get(i) {
                Some(Cell::Number(l)) => edits.push((l.at.clone(), literal(v, kind))),
                _ => bail!("value {} of {name} isn't written as a plain number", i + 1),
            }
        }
        Ok(self.replace(edits))
    }

    /// `write` for a table of strings: `dims` counts the strings, and each change is the
    /// bytes a string's cell is to hold.
    pub fn write_text(
        &self,
        name: &str,
        dims: &[usize],
        changes: &[(usize, Vec<u8>)],
    ) -> Result<String> {
        let cells = self.read(name, dims)?;
        let mut edits = Vec::new();
        for (i, v) in changes {
            match cells.get(*i) {
                Some(Cell::Text(at, _)) => edits.push((at.clone(), ctext::to_c(v))),
                _ => bail!("text {} of {name} isn't written as a string", i + 1),
            }
        }
        Ok(self.replace(edits))
    }

    fn replace(&self, mut edits: Vec<(Range<usize>, String)>) -> String {
        // from the end, so the places still to change don't move
        edits.sort_by_key(|(r, _)| std::cmp::Reverse(r.start));
        let mut out = self.text.clone();
        for (r, t) in edits {
            out.replace_range(r, &t);
        }
        out
    }
}

/// The depth inside a list.
fn depth_of(v: &[Node]) -> usize {
    v.iter().map(depth).max().unwrap_or(0)
}

/// `value` written the way C wants it for a float or an integer table.
fn literal(value: f64, (single, float): (bool, bool)) -> String {
    match (single, float) {
        (true, _) => format!("{:?}f", value as f32),
        (_, true) => format!("{value:?}"),
        _ => format!("{value:.0}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: &str = "\
#include \"x.h\"
extern f32 grid[2][3];
void use(void) { f32 y = grid[0][1]; }
/* grid = { 9 } */
f32 grid[2][3] = {
    { 0.5f, -1.0f, 2.0f }, // first
    { 0x10, 7 },
};
static s16 one = 45;
Caps caps = { 1.0f, 0.66f };
Table chars = {
    { { 1, 2 }, { 3, 4 } },
    { 0, 0 },
};
u8 flat[2][2] = { 1, 2, 3, NAME };
u8 iffy[2] = {
#if 1
    1,
#endif
};
#if 1
u8 twice[1] = { 1 };
#else
u8 twice[1] = { 2 };
#endif
";

    #[test]
    fn a_table_defined_twice_is_left_alone() {
        assert!(Source::new(SRC.into(), 3).read("twice", &[1]).is_err());
    }

    #[test]
    fn a_release_has_its_own_numbers() {
        let text = "\
#if VERSION >= VERSION_EU
s16 a[2] = { 9, 9 };
#else
s16 a[2] = { US_JP(5, 3), 7 };
#endif
s16 b[1] = { 4 };
";
        let us = Source::new(text.into(), 3);
        let jp = Source::new(text.into(), 2);
        let get = |s: &Source, n: &str, d: usize| -> Vec<(f64, Vec<&'static str>)> {
            let one = |c: &Cell| match c {
                Cell::Number(l) => (l.value, s.shared(l.at.start)),
                _ => panic!("{c:?}"),
            };
            s.read(n, &[d]).unwrap().iter().map(one).collect()
        };
        assert_eq!(get(&us, "a", 2), [(5.0, vec![]), (7.0, vec!["Japanese"])]);
        assert_eq!(get(&jp, "a", 2), [(3.0, vec![]), (7.0, vec!["American"])]);
        assert_eq!(get(&jp, "b", 1), [(4.0, vec!["American", "European"])]);
        let new = jp.write("a", &[2], (false, false), &[(0, 6.0)]).unwrap();
        assert_eq!(new, text.replace("US_JP(5, 3)", "US_JP(5, 6)"));
    }

    #[test]
    fn knows_the_type_a_file_gives() {
        let src = Source::new(
            "static E(s16, CHAR_ID) a[2] = {1, 2};\nVecXYZ b = {0};\nStats c = {0};\nu32 d[1] = {1};\n"
                .into(),
            3,
        );
        let ty = |n| src.number_type(n);
        assert_eq!(
            [ty("a"), ty("b"), ty("c"), ty("d"), ty("e")],
            [Some("s16"), Some("f32"), None, Some("u32"), None]
        );
    }

    fn values(name: &str, dims: &[usize]) -> Vec<Option<f64>> {
        let get = |c: &Cell| match c {
            Cell::Number(l) => Some(l.value),
            _ => None,
        };
        Source::new(SRC.into(), 3)
            .read(name, dims)
            .unwrap()
            .iter()
            .map(get)
            .collect()
    }

    #[test]
    fn reads_shapes() {
        let n = Some;
        assert_eq!(
            values("grid", &[2, 3]),
            [n(0.5), n(-1.0), n(2.0), n(16.0), n(7.0), None]
        );
        assert_eq!(values("one", &[]), [n(45.0)]);
        assert_eq!(values("caps", &[1, 2])[0], n(1.0));
        assert_eq!(values("chars", &[2, 2]), [n(1.0), n(2.0), n(3.0), n(4.0)]);
        assert_eq!(values("flat", &[2, 2]), [n(1.0), n(2.0), n(3.0), None]);
        assert!(Source::new(SRC.into(), 3).read("iffy", &[2]).is_err());
        assert!(Source::new(SRC.into(), 3).read("nothing", &[2]).is_err());
    }

    #[test]
    fn reads_and_writes_strings() {
        let text = "\
char names[3][8] = {\"ONE\", /* 2 */ \"T\" \"WO\",\n    NAME};
static char title[0x10] = \"A, {B}\";
char bytes[2][2] = {{1, 2}, {3, 4}};
char braces[2][4] = {{\"A\"}, {\"B\"}};
char letters[2] = {'a', 'b'};
";
        let src = Source::new(text.into(), 3);
        let get = |n: &str, d: &[usize]| -> Vec<Option<Vec<u8>>> {
            let one = |c: &Cell| match c {
                Cell::Text(_, b) => Some(b.clone()),
                _ => None,
            };
            src.read(n, d).unwrap().iter().map(one).collect()
        };
        assert_eq!(src.number_type("names"), Some("char"));
        assert_eq!(
            get("names", &[3]),
            [Some(b"ONE".to_vec()), Some(b"TWO".to_vec()), None]
        );
        assert_eq!(get("title", &[]), [Some(b"A, {B}".to_vec())]);
        assert_eq!(get("letters", &[]), [None]);
        assert_eq!(get("bytes", &[2]), [None, None]);
        assert_eq!(
            get("braces", &[2]),
            [Some(b"A".to_vec()), Some(b"B".to_vec())]
        );
        let new = [(1, b"2\"\0\0".to_vec())];
        assert_eq!(
            src.write_text("names", &[3], &new).unwrap(),
            text.replace("\"T\" \"WO\"", "\"2\\\"\"")
        );
        let new = [(2, b"X".to_vec())];
        assert!(src.write_text("names", &[3], &new).is_err());
    }

    #[test]
    fn writes_only_the_numbers_asked_for() {
        let out = Source::new(SRC.into(), 3)
            .write("grid", &[2, 3], (true, true), &[(1, 0.44), (3, 3.0)])
            .unwrap();
        assert!(out.contains("{ 0.5f, 0.44f, 2.0f }, // first\n    { 3.0f, 7 },"));
        assert_eq!(out.replace("0.44f", "-1.0f").replace("3.0f", "0x10"), SRC);
        assert_eq!(
            Source::new(SRC.into(), 3)
                .write("one", &[], (false, false), &[(0, -3.0)])
                .unwrap(),
            SRC.replace("one = 45", "one = -3")
        );
        assert!(Source::new(SRC.into(), 3)
            .write("grid", &[2, 3], (true, true), &[(5, 1.0)])
            .is_err());
        assert!(Source::new(SRC.into(), 3)
            .write("flat", &[2, 2], (false, false), &[(3, 1.0)])
            .is_err());
    }
}
