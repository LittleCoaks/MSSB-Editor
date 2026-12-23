//! Macros of the decomp's C that write a row of a table: `UI_DESC(4, 1, 7, 0, 9, 2)` for
//! `{0, 4, {0.0f, 0.0f}, 0xFFFFFFFF, 1, 7, 0, 9, 0.0f, FALSE, 1, 2}`.
//!
//! [`Macros`] collects the macros of the source, and [`Macros::unroll`] writes out the calls of
//! those that stand for one or more `{ lists }`. Other macros stay as they are.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;
use std::sync::Arc;

use crate::ctable::blank;
use crate::cver::arguments;

#[derive(Debug, Clone, PartialEq, Hash)]
struct Macro {
    params: Vec<String>,
    body: String,
}

/// The macros with arguments that one file defines, by name. None is one with two definitions.
#[derive(Debug, Clone, Default, PartialEq, Hash)]
pub struct FileMacros(BTreeMap<String, Option<Macro>>);

/// A part of what a macro stands for.
#[derive(Debug, Clone)]
enum Piece {
    Text(String),
    Param(usize),
}

/// The macros a file can use.
#[derive(Default)]
pub struct Macros {
    shared: Arc<FileMacros>,
    own: FileMacros,
    known: RefCell<HashMap<String, Option<Arc<Vec<Piece>>>>>,
}

/// One written-out call.
pub struct Call {
    /// Its place in the text with the calls written out.
    pub new: Range<usize>,
    /// Its place in the file.
    pub old: Range<usize>,
    /// Each place an argument landed, and where the file has that argument.
    pub args: Vec<(Range<usize>, Range<usize>)>,
}

/// A file with its calls written out.
pub struct Unrolled {
    pub text: String,
    /// `text` as `blank` leaves it, and without what the release doesn't use.
    pub code: Vec<u8>,
    pub calls: Vec<Call>,
}

fn is_word(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

/// The words of `code` in `r`.
fn words(code: &[u8], r: Range<usize>) -> impl Iterator<Item = Range<usize>> + '_ {
    let mut i = r.start;
    std::iter::from_fn(move || {
        while i < r.end && !is_word(code[i]) {
            i += 1;
        }
        let start = i;
        while i < r.end && is_word(code[i]) {
            i += 1;
        }
        (start < i).then_some(start..i)
    })
}

/// The end of the preprocessor line at `at`, with the lines it goes on to.
fn line_end(code: &[u8], at: usize) -> usize {
    let mut last = b' ';
    for (k, &c) in code.iter().enumerate().skip(at) {
        if c == b'\n' && last != b'\\' {
            return k;
        }
        if !matches!(c, b' ' | b'\t' | b'\r' | b'\n') {
            last = c;
        } else if c == b'\n' {
            last = b' ';
        }
    }
    code.len()
}

/// Whether the line at `at` is a preprocessor line.
fn is_directive(code: &[u8], at: usize) -> bool {
    let first = code[at..].iter().find(|c| !matches!(c, b' ' | b'\t'));
    first == Some(&b'#')
}

impl FileMacros {
    /// `text` is as one release sees it (`cver::active`).
    pub fn scan(text: &str) -> FileMacros {
        let mut out = FileMacros::default();
        if !text.contains("define") {
            return out;
        }
        let code = blank(text);
        let mut at = 0;
        while at < code.len() {
            let directive = is_directive(&code, at);
            let end = if directive {
                line_end(&code, at)
            } else {
                let rest = code[at..].iter().position(|&c| c == b'\n');
                rest.map_or(code.len(), |k| at + k)
            };
            if directive {
                if let Some((name, m)) = define(text, &code, at..end) {
                    let known = out.0.entry(name).or_insert_with(|| Some(m.clone()));
                    if known.as_ref() != Some(&m) {
                        *known = None;
                    }
                }
            }
            at = end + 1;
        }
        out
    }

    /// Adds another file's. A name the two define differently is left out.
    pub fn add(&mut self, other: &FileMacros) {
        for (name, m) in &other.0 {
            let known = self.0.entry(name.clone()).or_insert_with(|| m.clone());
            if known != m {
                *known = None;
            }
        }
    }

    /// Tells one set of macros from another.
    pub fn stamp(&self) -> u64 {
        let mut h = DefaultHasher::new();
        self.hash(&mut h);
        h.finish()
    }
}

/// Reads `#define NAME(a, b) body`.
fn define(text: &str, code: &[u8], line: Range<usize>) -> Option<(String, Macro)> {
    let mut words = words(code, line.clone());
    if &code[words.next()?] != b"define" {
        return None;
    }
    let name = words.next()?;
    if code.get(name.end) != Some(&b'(') {
        return None;
    }
    let (params, close) = arguments(&code[..line.end], name.end)?;
    let params = params
        .iter()
        .map(|&(a, b)| text[a..b].trim().to_string())
        .collect();
    let body = close + 1..line.end;
    let mut out = String::new();
    for (k, c) in text[body.clone()].char_indices() {
        // a comment is a blank in `code`, and so is a line that goes on
        let gone = code[body.start + k] == b' ' || matches!(c, '\\' | '\r' | '\n');
        match gone && code[body.start + k] != b'S' {
            true if out.ends_with(' ') => {}
            true => out.push(' '),
            false => out.push(c),
        }
    }
    let m = Macro {
        params,
        body: out.trim().to_string(),
    };
    Some((text[name].to_string(), m))
}

impl Macros {
    /// Those of all headers, and those the file has itself.
    pub fn new(shared: Arc<FileMacros>, own: FileMacros) -> Macros {
        Macros {
            shared,
            own,
            known: RefCell::default(),
        }
    }

    /// What a macro stands for when that is one or more lists.
    fn lists(&self, name: &str, depth: usize) -> Option<Arc<Vec<Piece>>> {
        if let Some(k) = self.known.borrow().get(name) {
            return k.clone();
        }
        let m = self.own.0.get(name).or_else(|| self.shared.0.get(name))?;
        let m = m.as_ref().filter(|_| depth < 16)?;
        let pieces = self
            .pieces(&m.body, &m.params, depth)
            .filter(|p| is_lists(p));
        let pieces = pieces.map(Arc::new);
        let mut known = self.known.borrow_mut();
        known.insert(name.to_string(), pieces.clone());
        pieces
    }

    /// Splits a macro's text at its parameters, and writes out the calls in it.
    fn pieces(&self, text: &str, params: &[String], depth: usize) -> Option<Vec<Piece>> {
        let code = blank(text);
        if code.contains(&b'#') {
            return None;
        }
        let mut out = Vec::new();
        let (mut done, mut i) = (0, 0);
        while let Some(w) = words(&code, i..code.len()).next() {
            i = w.end;
            let word = &text[w.clone()];
            if let Some(p) = params.iter().position(|p| p == word) {
                out.push(Piece::Text(text[done..w.start].to_string()));
                out.push(Piece::Param(p));
                done = w.end;
                continue;
            }
            let Some((lists, args, close)) = self.call(&code, &w, word, depth + 1) else {
                continue;
            };
            out.push(Piece::Text(text[done..w.start].to_string()));
            let args = args.iter().map(|&(a, b)| {
                let t = text[a..b].trim();
                self.pieces(t, params, depth + 1)
            });
            let args = args.collect::<Option<Vec<_>>>()?;
            for p in lists.iter() {
                match p {
                    Piece::Text(_) => out.push(p.clone()),
                    Piece::Param(n) => out.extend(args.get(*n)?.iter().cloned()),
                }
            }
            done = close + 1;
            i = done;
        }
        out.push(Piece::Text(text[done..].to_string()));
        Some(out)
    }

    /// The lists, arguments and closing bracket of the call at the word `w`, if it is one.
    #[allow(clippy::type_complexity)]
    fn call(
        &self,
        code: &[u8],
        w: &Range<usize>,
        word: &str,
        depth: usize,
    ) -> Option<(Arc<Vec<Piece>>, Vec<(usize, usize)>, usize)> {
        if code.get(w.end) != Some(&b'(') {
            return None;
        }
        let lists = self.lists(word, depth)?;
        let (args, close) = arguments(code, w.end)?;
        let m = self.own.0.get(word).or_else(|| self.shared.0.get(word))?;
        (m.as_ref()?.params.len() == args.len()).then_some((lists, args, close))
    }

    /// Writes out the calls in a file. None when it has none. `code` is `text` blanked, as one
    /// release sees it.
    pub fn unroll(&self, text: &str, code: &[u8]) -> Option<Unrolled> {
        let mut out = Unrolled {
            text: String::new(),
            code: Vec::new(),
            calls: Vec::new(),
        };
        let mut done = 0;
        let mut at = 0;
        while at < code.len() {
            if is_directive(code, at) {
                at = line_end(code, at) + 1;
                continue;
            }
            let rest = code[at..].iter().position(|&c| c == b'\n');
            let end = rest.map_or(code.len(), |k| at + k);
            let mut i = at;
            at = end + 1;
            while let Some(w) = words(code, i..end.max(i)).next() {
                i = w.end;
                let Some((lists, args, close)) = self.call(code, &w, &text[w.clone()], 0) else {
                    continue;
                };
                out.text.push_str(&text[done..w.start]);
                out.code.extend_from_slice(&code[done..w.start]);
                let start = out.text.len();
                let mut placed = Vec::new();
                for p in lists.iter() {
                    let from = out.text.len();
                    match p {
                        Piece::Text(t) => {
                            out.text.push_str(t);
                            out.code.extend(blank(t));
                        }
                        Piece::Param(n) => {
                            let (a, b) = args[*n];
                            // spaces around it don't belong to it, but what another release
                            // uses does: US_JP(5, 3)
                            let t = &text[a..b];
                            let a = a + (t.len() - t.trim_start().len());
                            let b = a + t.trim().len();
                            out.text.push_str(&text[a..b]);
                            out.code.extend_from_slice(&code[a..b]);
                            placed.push((from..out.text.len(), a..b));
                        }
                    }
                }
                out.calls.push(Call {
                    new: start..out.text.len(),
                    old: w.start..close + 1,
                    args: placed,
                });
                done = close + 1;
                i = done;
                if i > end {
                    // the call went on to a later line; go on behind it
                    at = i;
                    break;
                }
            }
        }
        if out.calls.is_empty() {
            return None;
        }
        out.text.push_str(&text[done..]);
        out.code.extend_from_slice(&code[done..]);
        Some(out)
    }
}

/// Whether a macro stands for `{ .. }`, for several of them or for several values, and not for
/// statements.
fn is_lists(p: &[Piece]) -> bool {
    let mut text = String::new();
    for p in p {
        match p {
            Piece::Text(t) => text.push_str(t),
            Piece::Param(_) => text.push('0'),
        }
    }
    let code = blank(text.trim());
    if code.contains(&b';') {
        return false;
    }
    let mut depth = 0;
    let several = code.iter().any(|c| {
        match c {
            b'(' | b'{' | b'[' => depth += 1,
            b')' | b'}' | b']' => depth -= 1,
            _ => {}
        }
        *c == b',' && depth == 0
    });
    several || (code.first() == Some(&b'{') && code.last() == Some(&b'}'))
}

impl Unrolled {
    /// Where the file has what is at `at`. Inside a call that is its argument or the call.
    pub fn old(&self, at: usize) -> usize {
        let n = self.calls.partition_point(|c| c.new.end <= at);
        if let Some(c) = self.calls.get(n).filter(|c| c.new.start <= at) {
            let arg = c.args.iter().find(|(new, _)| new.contains(&at));
            return arg.map_or(c.old.start, |(new, old)| old.start + at - new.start);
        }
        match n.checked_sub(1).map(|n| &self.calls[n]) {
            Some(c) => c.old.end + at - c.new.end,
            None => at,
        }
    }

    /// Changes to `text` as changes to the file. An argument is changed where it is written. A
    /// call whose change is in a value the macro sets itself is replaced with what it stands
    /// for.
    pub fn edits(&self, edits: Vec<(Range<usize>, String)>) -> Vec<(Range<usize>, String)> {
        let mut out = Vec::new();
        let mut inside: BTreeMap<usize, Vec<(Range<usize>, String)>> = BTreeMap::new();
        for (r, t) in edits {
            let n = self.calls.partition_point(|c| c.new.end <= r.start);
            match self.calls.get(n).filter(|c| c.new.start <= r.start) {
                Some(_) => inside.entry(n).or_default().push((r, t)),
                None => {
                    let start = self.old(r.start);
                    out.push((start..start + r.len(), t));
                }
            }
        }
        for (n, mut edits) in inside {
            let c = &self.calls[n];
            let place = |r: &Range<usize>| {
                let holds = |a: &Range<usize>| a.start <= r.start && r.end <= a.end;
                let (new, old) = c.args.iter().find(|(new, _)| holds(new))?;
                // an argument used twice would change the other place too
                let once = c.args.iter().filter(|(_, o)| o == old).count() == 1;
                let start = old.start + r.start - new.start;
                once.then_some(start..start + r.len())
            };
            let places: Option<Vec<_>> = edits.iter().map(|(r, _)| place(r)).collect();
            if let Some(places) = places {
                out.extend(places.into_iter().zip(edits.into_iter().map(|e| e.1)));
                continue;
            }
            let mut text = self.text[c.new.clone()].to_string();
            edits.sort_by_key(|(r, _)| std::cmp::Reverse(r.start));
            for (r, t) in edits {
                text.replace_range(r.start - c.new.start..r.end - c.new.start, &t);
            }
            out.push((c.old.clone(), text));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: &str = "#define ROW(a, b) \\\n    {0, a, {0.5f, \"a,b\"}, /* x */ b} // row\n\
        #define PAIR(n) ROW(n, 1), ROW((n) - 1, 2)\n#define STOP() do { x(); } while (0)\n\
        #define TWICE(x) {x, x}\n#define NUM(x) ((x) + 1)\n#define NAME 4\n";

    fn unroll(src: &str) -> Option<Unrolled> {
        let shared = Arc::new(FileMacros::scan(HEADER));
        let m = Macros::new(shared, FileMacros::scan(src));
        m.unroll(src, &blank(src))
    }

    #[test]
    fn writes_out_rows_only() {
        let u = unroll("T a[] = {\n    ROW(4, X), // ROW(1, 2)\n    PAIR(7),\n};\n").unwrap();
        assert_eq!(
            u.text,
            "T a[] = {\n    {0, 4, {0.5f, \"a,b\"}, X}, // ROW(1, 2)\n    \
             {0, 7, {0.5f, \"a,b\"}, 1}, {0, (7) - 1, {0.5f, \"a,b\"}, 2},\n};\n"
        );
        assert_eq!(u.text.len(), u.code.len());
        assert!(unroll("int a = NUM(3);\nvoid f(void) { STOP(); }\n").is_none());
        // a macro that is some of the values of a row
        let src = "#define SONG(n) 29, n\nu8 a[] = { SONG(3), 4 };\n";
        let u = unroll(src).unwrap();
        assert_eq!(u.text, "#define SONG(n) 29, n\nu8 a[] = { 29, 3, 4 };\n");
        // called with the wrong number of arguments
        assert!(unroll("T a = ROW(1);\n").is_none());
        // the file's own macro goes before a header's
        let own = unroll("#define ROW(a, b) {b}\nT a = ROW(1,\n  2);\nT b = ROW(3, 4);\n");
        assert_eq!(
            own.unwrap().text,
            "#define ROW(a, b) {b}\nT a = {2};\nT b = {4};\n"
        );
    }

    fn change(src: &str, edits: &[(&str, &str)]) -> String {
        let u = unroll(src).unwrap();
        let find = |(from, to): &(&str, &str)| {
            let at = u.text.find(from).unwrap();
            (at..at + from.len(), to.to_string())
        };
        let mut edits = u.edits(edits.iter().map(find).collect());
        edits.sort_by_key(|(r, _)| std::cmp::Reverse(r.start));
        let mut out = src.to_string();
        for (r, t) in edits {
            out.replace_range(r, &t);
        }
        out
    }

    #[test]
    fn changes_go_back_to_the_call() {
        let src = "T a[] = { ROW( 41 , X), ROW(5, 6) };\nint z = 99;\n";
        assert_eq!(
            change(src, &[("41", "7"), ("99", "98")]),
            "T a[] = { ROW( 7 , X), ROW(5, 6) };\nint z = 98;\n"
        );
        // a value the macro sets
        assert_eq!(
            change(src, &[("0.5f", "2.0f"), ("41", "8")]),
            "T a[] = { {0, 8, {2.0f, \"a,b\"}, X}, ROW(5, 6) };\nint z = 99;\n"
        );
        // an argument that is used twice
        assert_eq!(
            change("T a = TWICE(31);\n", &[("31", "4")]),
            "T a = {4, 31};\n"
        );
    }

    #[test]
    fn a_name_with_two_meanings_is_left_alone() {
        let mut m = FileMacros::scan("#define A(x) {x}\n#define B(x) {x}\n");
        m.add(&FileMacros::scan("#define A(x) {x, 1}\n#define B(x) {x}\n"));
        let src = "T a = A(1);\nT b = B(1);\n";
        let u = Macros::new(m.into(), FileMacros::default()).unroll(src, &blank(src));
        assert_eq!(u.unwrap().text, "T a = A(1);\nT b = {1};\n");
    }
}
