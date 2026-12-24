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
//!
//! A macro that stands for a whole row is read as that row (`cmacro`).

use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Arc, OnceLock};

use crate::cmacro::{FileMacros, Macros, Unrolled};
use crate::cnames::Names;
use crate::cstruct::Shape;
use crate::{ctext, cver, srcindex};
use anyhow::{bail, Result};

/// One written element.
#[derive(Debug, Clone, PartialEq)]
pub struct Literal {
    pub at: Range<usize>,
    pub value: f64,
    pub text: String,
}

impl Literal {
    /// The literal for another value. A whole number in hex stays in hex, as wide as it was.
    fn with(&self, value: f64, kind: (bool, bool)) -> String {
        let hex = self.text.get(..2).filter(|p| p.eq_ignore_ascii_case("0x"));
        let Some(prefix) = hex.filter(|_| value >= 0.0 && kind == (false, false)) else {
            return literal(value, kind);
        };
        let digits = self.text[2..].trim_end_matches(['u', 'U', 'l', 'L']);
        let (w, v) = (digits.len(), value as u64);
        if digits.contains(|c: char| c.is_ascii_lowercase()) {
            format!("{prefix}{v:0w$x}")
        } else {
            format!("{prefix}{v:0w$X}")
        }
    }
}

/// A cell's new number: the cell, the value, whether it is an f32 and whether it is a float,
/// and the name to write for it if it has one.
pub type NewNumber = (usize, f64, (bool, bool), Option<String>);

/// What stands at an element's place.
#[derive(Debug, Clone, PartialEq)]
pub enum Cell {
    /// Left out of the initializer: C makes it 0.
    Missing,
    /// Something other than a plain number.
    Other,
    Number(Literal),
    /// A name for a number.
    Name(Literal),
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

/// How the source writes an attribute of the compiler. Each has a bracket after it.
pub(crate) const ATTRIBUTES: [&str; 2] = ["__attribute__", "ATTRIBUTE_ALIGN"];

/// The name in `E(u8, CHAR_ID) name[3][2] =`: the last word before the brackets.
fn declared(code: &[u8], line: usize, eq: usize) -> Option<(String, usize)> {
    let mut end = eq;
    loop {
        while end > line && code[end - 1].is_ascii_whitespace() {
            end -= 1;
        }
        if end == line {
            break;
        }
        end = match code[end - 1] {
            b']' => (line..end).rev().find(|&k| code[k] == b'[')?,
            // `name[4] __attribute__((aligned(32))) =` or `name[4] ATTRIBUTE_ALIGN(4) =`
            b')' => (line..end).rev().find(|&k| {
                ATTRIBUTES
                    .iter()
                    .any(|a| code[k..end].starts_with(a.as_bytes()))
            })?,
            _ => break,
        };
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

/// Puts `items` into `out` (the elements of an array with `dims`), the way C fills an aggregate.
fn fill(src: &Source, items: &[Node], dims: &[usize], out: &mut [Cell]) -> Result<()> {
    let step: usize = dims.iter().skip(1).product();
    let mut at = 0;
    for n in items {
        if at >= out.len() {
            break; // padding after the part we show
        }
        match n {
            Node::Leaf(r) => {
                out[at] = src.cell(r);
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
                    out[at] = src.cell(r);
                    at += 1;
                }
                _ => bail!("the table has more levels than expected"),
            },
        }
    }
    Ok(())
}

fn count(shape: &Shape) -> usize {
    match shape {
        Shape::Value { .. } => 1,
        Shape::List(v) => v.iter().map(count).sum(),
    }
}

/// The items of one brace list, on their way into the cells of a struct.
struct Filling<'a> {
    items: &'a [Node],
    at: usize,
    /// The cell of the first item that isn't a plain value. It can be a macro that stands
    /// for several.
    unclear: Option<usize>,
    /// Whether the items ran out.
    short: bool,
}

/// Fills one value or list of a struct from the items of a list. As in C, a member that is a
/// struct or an array itself can have its braces left out. Every value of `shape` adds one
/// cell to `out`.
fn fill_shape(src: &Source, shape: &Shape, from: &mut Filling, out: &mut Vec<Cell>) -> Result<()> {
    match (from.items.get(from.at), shape) {
        (None, Shape::Value { .. }) => {
            from.short = true;
            out.push(Cell::Missing);
        }
        (Some(Node::Leaf(r)), Shape::Value { .. }) => {
            let c = src.cell(r);
            if c == Cell::Other {
                if matches!(src.text.as_bytes().get(r.start), Some(b'.' | b'[')) {
                    bail!("the table names the fields it sets");
                }
                from.unclear.get_or_insert(out.len());
            }
            out.push(c);
            from.at += 1;
        }
        (Some(Node::List(inner)), Shape::Value { .. }) => {
            out.push(match inner.as_slice() {
                [] => Cell::Missing,
                [Node::Leaf(r)] => src.cell(r),
                // a string written as its characters
                _ => Cell::Other,
            });
            from.at += 1;
        }
        (Some(Node::List(inner)), Shape::List(parts)) => {
            fill_list(src, parts, inner, out)?;
            from.at += 1;
        }
        (_, Shape::List(parts)) => {
            for p in parts {
                fill_shape(src, p, from, out)?;
            }
        }
    }
    Ok(())
}

fn fill_list(src: &Source, parts: &[Shape], items: &[Node], out: &mut Vec<Cell>) -> Result<()> {
    let mut from = Filling {
        items,
        at: 0,
        unclear: None,
        short: false,
    };
    // with one item for each member no braces are left out, so a name where a struct goes is
    // a macro for all of it
    let whole = items.len() == parts.len();
    for p in parts {
        match (items.get(from.at), p) {
            (Some(Node::Leaf(r)), Shape::List(_)) if whole && src.cell(r) == Cell::Other => {
                out.extend(std::iter::repeat_n(Cell::Other, count(p)));
                from.at += 1;
            }
            _ => fill_shape(src, p, &mut from, out)?,
        }
    }
    if from.at < items.len() {
        bail!("the table has more values than its struct");
    }
    // a list that looks too short has a macro standing for several values, and what follows
    // the macro isn't where it seems
    if let (Some(first), true) = (from.unclear, from.short) {
        out[first..].fill(Cell::Other);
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
    /// The file with its row macros written out. Every place in a [`Cell`] is one in here.
    text: String,
    /// The file as it is, and how to get back to it, when it has such macros.
    unrolled: Option<(String, Unrolled)>,
    names: Arc<Names>,
    version: i64,
    code: Vec<u8>,
    defs: HashMap<String, Place>,
    /// The code as the other releases see it, made when first asked for.
    others: OnceLock<Vec<(&'static str, Vec<u8>)>>,
}

impl Source {
    /// `version` is the release to read it as (`cver::Build`), `macros` are those of the
    /// headers, and `names` the numbers that have one.
    pub fn new(
        mut text: String,
        version: i64,
        macros: &Arc<FileMacros>,
        names: &Arc<Names>,
    ) -> Source {
        let active = cver::active(&text, version);
        let mut code = blank(&active);
        let macros = Macros::new(macros.clone(), FileMacros::scan(&active));
        let mut unrolled = None;
        if let Some(mut u) = macros.unroll(&text, &code) {
            let file = std::mem::replace(&mut text, u.text.clone());
            code = std::mem::take(&mut u.code);
            unrolled = Some((file, u));
        }
        let defs = definitions(&code);
        Source {
            text,
            unrolled,
            names: names.clone(),
            version,
            code,
            defs,
            others: OnceLock::new(),
        }
    }

    /// What is written at a place.
    fn cell(&self, r: &Range<usize>) -> Cell {
        let mut r = r.clone();
        // a macro puts brackets around what it is given: `(5)`
        while let Some(t) = self.text[r.clone()]
            .strip_prefix('(')
            .and_then(|t| t.strip_suffix(')'))
        {
            let from = r.start + 1 + (t.len() - t.trim_start().len());
            r = from..from + t.trim().len();
        }
        let r = &r;
        let text = &self.text[r.clone()];
        match number(text) {
            Some(value) => Cell::Number(Literal {
                at: r.clone(),
                value,
                text: text.to_string(),
            }),
            None => match (ctext::from_c(text), self.names.value(text)) {
                (Some(b), _) => Cell::Text(r.clone(), b),
                (_, Some(v)) => Cell::Name(Literal {
                    at: r.clone(),
                    value: v as f64,
                    text: text.to_string(),
                }),
                _ => Cell::Other,
            },
        }
    }

    /// The other releases that are built with what is written at `at`.
    pub fn shared(&self, at: usize) -> Vec<&'static str> {
        let others = self.others.get_or_init(|| {
            let rest = cver::BUILDS.iter().filter(|b| b.version != self.version);
            let file = self.unrolled.as_ref().map_or(&self.text, |(f, _)| f);
            rest.map(|b| (b.word, blank(&cver::active(file, b.version))))
                .collect()
        });
        let at = self.unrolled.as_ref().map_or(at, |(_, u)| u.old(at));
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
            Node::Leaf(r) => out[0] = self.cell(r),
            Node::List(v) => fill(self, v, &shape, &mut out)?,
        }
        Ok(out)
    }

    /// The struct the file says the table is made of. None for a number or a pointer.
    pub fn record_type(&self, name: &str) -> Option<String> {
        let &(line, start, _) = self.defs.get(name)?;
        let before = std::str::from_utf8(&self.code[line..start]).ok()?;
        srcindex::record_type(before)
    }

    /// `read` for a table of structs: `shape` is one of them, and each of its values is a cell.
    pub fn read_records(&self, name: &str, dims: &[usize], shape: &Shape) -> Result<Vec<Cell>> {
        let Some(&(_, _, at)) = self.defs.get(name) else {
            bail!("{name} is not defined in this file");
        };
        let (root, _) = node(&self.code, at)?;
        let whole = dims
            .iter()
            .rev()
            .fold(shape.clone(), |s, &n| Shape::List(vec![s; n]));
        let mut out = Vec::new();
        if matches!(root, Node::Leaf(_)) {
            bail!("the table isn't written as a list");
        }
        let mut from = Filling {
            items: &[root],
            at: 0,
            unclear: None,
            short: false,
        };
        fill_shape(self, &whole, &mut from, &mut out)?;
        Ok(out)
    }

    /// The text with the given cells changed. Strings are the bytes their cells are to hold.
    pub fn write_cells(
        &self,
        name: &str,
        cells: &[Cell],
        numbers: &[NewNumber],
        texts: &[(usize, Vec<u8>)],
    ) -> Result<String> {
        let mut edits = Vec::new();
        for (i, v, kind, word) in numbers {
            match cells.get(*i) {
                Some(Cell::Number(l) | Cell::Name(l)) => {
                    let new = word.clone().unwrap_or_else(|| l.with(*v, *kind));
                    edits.push((l.at.clone(), new));
                }
                _ => bail!("value {} of {name} isn't written as a plain number", i + 1),
            }
        }
        for (i, v) in texts {
            match cells.get(*i) {
                Some(Cell::Text(at, _)) => edits.push((at.clone(), ctext::to_c(v))),
                _ => bail!("text {} of {name} isn't written as a string", i + 1),
            }
        }
        Ok(self.replace(edits))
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

    fn replace(&self, mut edits: Vec<(Range<usize>, String)>) -> String {
        let mut out = self.text.clone();
        if let Some((file, u)) = &self.unrolled {
            out.clone_from(file);
            edits = u.edits(edits);
        }
        // from the end, so the places still to change don't move
        edits.sort_by_key(|(r, _)| std::cmp::Reverse(r.start));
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

    fn source(text: &str, version: i64) -> Source {
        Source::new(
            text.into(),
            version,
            &Default::default(),
            &Default::default(),
        )
    }

    impl Source {
        fn write(
            &self,
            name: &str,
            dims: &[usize],
            kind: (bool, bool),
            changes: &[(usize, f64)],
        ) -> Result<String> {
            let v: Vec<_> = changes.iter().map(|&(i, v)| (i, v, kind, None)).collect();
            self.write_cells(name, &self.read(name, dims)?, &v, &[])
        }

        fn write_text(
            &self,
            name: &str,
            dims: &[usize],
            changes: &[(usize, Vec<u8>)],
        ) -> Result<String> {
            self.write_cells(name, &self.read(name, dims)?, &[], changes)
        }
    }

    #[test]
    fn hex_stays_hex() {
        let src = source("u32 a[4] = { 0x0F, 0x1c8, 0x20, 7 };\n", 3);
        let to = [(0, 255.0), (1, 171.0), (2, -1.0), (3, 8.0)];
        let out = src.write("a", &[4], (false, false), &to).unwrap();
        assert!(out.contains("{ 0xFF, 0x0ab, -1, 8 }"), "{out}");
    }

    #[test]
    fn a_struct_is_filled_as_c_fills_it() {
        let v = Shape::Value { text: false };
        let t = Shape::Value { text: true };
        let pos = Shape::List(vec![v.clone(); 2]);
        let row = Shape::List(vec![v.clone(), pos, t, v]);
        let src = source(
            "Row rows[3] = {\n    { 1, { 2, 3 }, \"ab\", MODE_A },\n    { 4, 5, 6, \"c\" },\n};\n\
             Row flat[2] = { 1, 2, 3, \"a\", 4, 5, 6, 7, \"b\", 8 };\n\
             Row many = { 1, { 2, 3, 9 }, \"a\", 4 };\nRow set = { .id = 3 };\nRow no = OTHER;\n\
             Row macros[3] = { ROW(1, 2), { 1, TWO, 7 }, { 1, { 2, 3 }, \"a\", 4 } };\n",
            3,
        );
        let show = |n: &str, dims: &[usize]| -> Result<Vec<String>> {
            let cells = src.read_records(n, dims, &row)?;
            Ok(cells
                .iter()
                .map(|c| match c {
                    Cell::Number(l) | Cell::Name(l) => l.text.clone(),
                    Cell::Text(_, b) => String::from_utf8_lossy(b).into(),
                    Cell::Missing => "-".into(),
                    Cell::Other => "?".into(),
                })
                .collect())
        };
        assert_eq!(
            show("rows", &[3]).unwrap(),
            ["1", "2", "3", "ab", "?", "4", "5", "6", "c", "-", "-", "-", "-", "-", "-"]
        );
        assert_eq!(
            show("flat", &[2]).unwrap(),
            ["1", "2", "3", "a", "4", "5", "6", "7", "b", "8"]
        );
        assert_eq!(
            show("macros", &[3]).unwrap(),
            ["?", "?", "?", "?", "?", "1", "?", "?", "?", "?", "1", "2", "3", "a", "4"]
        );
        for n in ["many", "set", "no"] {
            assert!(show(n, &[]).is_err(), "{n}");
        }
        let cells = src.read_records("rows", &[3], &row).unwrap();
        let out = src
            .write_cells(
                "rows",
                &cells,
                &[(6, 7.5, (true, true), None)],
                &[(3, b"xy\0".to_vec())],
            )
            .unwrap();
        assert!(out.contains("{ 1, { 2, 3 }, \"xy\", MODE_A },\n    { 4, 7.5f, 6, \"c\" }"));
    }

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
        assert!(source(SRC, 3).read("twice", &[1]).is_err());
    }

    #[test]
    fn an_attribute_is_no_part_of_the_name() {
        let s = source("u8 a[2] __attribute__((aligned(32))) = { 1, 2 };\n", 3);
        assert_eq!(s.read("a", &[2]).unwrap().len(), 2);
    }

    #[test]
    fn a_number_in_brackets_is_a_number() {
        let s = source(
            "#define ANIM(n) 7, (n)\nu8 a[3] = { ANIM(4), (1) + (2) };\n",
            3,
        );
        let cells = s.read("a", &[3]).unwrap();
        let Cell::Number(l) = &cells[1] else {
            panic!("{:?}", cells[1]);
        };
        assert_eq!((l.value, l.text.as_str()), (4.0, "4"));
        assert!(matches!(cells[2], Cell::Other));
        let new = s.write("a", &[3], (false, false), &[(1, 9.0)]);
        assert!(new.unwrap().contains("ANIM(9), (1)"));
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
        let us = source(text, 3);
        let jp = source(text, 2);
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
        let src = source(
            "static E(s16, CHAR_ID) a[2] = {1, 2};\nVecXYZ b = {0};\nStats c = {0};\nu32 d[1] = {1};\n"
                ,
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
        source(SRC, 3)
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
        assert!(source(SRC, 3).read("iffy", &[2]).is_err());
        assert!(source(SRC, 3).read("nothing", &[2]).is_err());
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
        let src = source(text, 3);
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
        let out = source(SRC, 3)
            .write("grid", &[2, 3], (true, true), &[(1, 0.44), (3, 3.0)])
            .unwrap();
        assert!(out.contains("{ 0.5f, 0.44f, 2.0f }, // first\n    { 3.0f, 7 },"));
        assert_eq!(out.replace("0.44f", "-1.0f").replace("3.0f", "0x10"), SRC);
        assert_eq!(
            source(SRC, 3)
                .write("one", &[], (false, false), &[(0, -3.0)])
                .unwrap(),
            SRC.replace("one = 45", "one = -3")
        );
        assert!(source(SRC, 3)
            .write("grid", &[2, 3], (true, true), &[(5, 1.0)])
            .is_err());
        assert!(source(SRC, 3)
            .write("flat", &[2, 2], (false, false), &[(3, 1.0)])
            .is_err());
    }

    #[test]
    fn a_row_macro_is_read_as_the_row() {
        let head = "#define AT(id, layer) {id, {0.0f, 0.0f}, 0xFF, layer}\n";
        let macros = Arc::new(FileMacros::scan(head));
        let text = "R a[2] = {\n    AT(US_JP(5, 3), 7), // one\n    AT(6, BACK),\n};\n";
        let value = || Shape::Value { text: false };
        let shape = Shape::List(vec![
            value(),
            Shape::List(vec![value(), value()]),
            value(),
            value(),
        ]);
        let src = Source::new(text.into(), 3, &macros, &Default::default());
        let cells = src.read_records("a", &[2], &shape).unwrap();
        let shown: Vec<_> = cells
            .iter()
            .map(|c| match c {
                Cell::Number(l) => (Some(l.value), src.shared(l.at.start)),
                _ => (None, vec![]),
            })
            .collect();
        let all = vec!["Japanese", "European"];
        assert_eq!(shown[0], (Some(5.0), vec!["European"]));
        assert_eq!(shown[1], (Some(0.0), all.clone()));
        assert_eq!(shown[4], (Some(7.0), all.clone()));
        assert_eq!(shown[5], (Some(6.0), all));
        assert_eq!(shown[9].0, None);

        let write = |v: &[(usize, f64, (bool, bool))]| {
            let v: Vec<_> = v.iter().map(|&(i, v, kind)| (i, v, kind, None)).collect();
            src.write_cells("a", &cells, &v, &[])
        };
        assert_eq!(
            write(&[(0, 9.0, (false, false))]).unwrap(),
            text.replace("US_JP(5, 3)", "US_JP(9, 3)")
        );
        // moving it takes a value the macro doesn't ask for
        assert_eq!(
            write(&[(1, 1.5, (true, true)), (4, 8.0, (false, false))]).unwrap(),
            text.replace("AT(US_JP(5, 3), 7)", "{US_JP(5, 3), {1.5f, 0.0f}, 0xFF, 8}")
        );
    }

    #[test]
    fn names_for_numbers_are_values() {
        let names = crate::cnames::Constants::scan("enum { RED, GREEN = 7, BLUE };\n").names();
        let text = "s16 a[4] = { GREEN, 3, PURPLE, RED };\n";
        let src = Source::new(text.into(), 3, &Default::default(), &names.into());
        let cells = src.read("a", &[4]).unwrap();
        let shown = |c: &Cell| match c {
            Cell::Name(l) => format!("{}={}", l.text, l.value),
            Cell::Number(l) => l.text.clone(),
            _ => "?".into(),
        };
        let all: Vec<_> = cells.iter().map(shown).collect();
        assert_eq!(all, ["GREEN=7", "3", "?", "RED=0"]);
        let int = (false, false);
        let new = [
            (0, 8.0, int, Some("BLUE".to_string())),
            (1, 7.0, int, Some("GREEN".to_string())),
            (3, 12.0, int, None),
        ];
        assert_eq!(
            src.write_cells("a", &cells, &new, &[]).unwrap(),
            "s16 a[4] = { BLUE, GREEN, PURPLE, 12 };\n"
        );
        let unknown = [(2, 1.0, int, None)];
        assert!(src.write_cells("a", &cells, &unknown, &[]).is_err());
    }
}
