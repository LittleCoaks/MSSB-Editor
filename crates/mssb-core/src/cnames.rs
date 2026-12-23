//! Names for numbers in the decomp's C: enum values and `#define`s.
//!
//! [`Names`] knows what number a name is, and which names belong together, so a value the
//! source writes as `STADIUM_ID_MARIO_STADIUM` can be changed to another stadium.

use std::collections::{BTreeMap, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};

use crate::srcindex::strip_code;

/// Reads an integer expression: numbers, names, `+ - * /` and brackets.
pub(crate) struct Expr<'a> {
    rest: &'a str,
    name: &'a dyn Fn(&str) -> Option<i64>,
}

impl<'a> Expr<'a> {
    pub(crate) fn eval(text: &'a str, name: &'a dyn Fn(&str) -> Option<i64>) -> Option<i64> {
        let mut e = Expr {
            rest: text.trim(),
            name,
        };
        let v = e.sum(0)?;
        e.rest.is_empty().then_some(v)
    }

    /// Takes one of `ops` if it comes next.
    fn take(&mut self, ops: &[char]) -> Option<char> {
        let c = self.rest.chars().next().filter(|c| ops.contains(c))?;
        self.rest = self.rest[1..].trim_start();
        Some(c)
    }

    fn sum(&mut self, depth: usize) -> Option<i64> {
        let mut v = self.product(depth)?;
        while let Some(op) = self.take(&['+', '-']) {
            let r = self.product(depth)?;
            v = if op == '+' {
                v.checked_add(r)?
            } else {
                v.checked_sub(r)?
            };
        }
        Some(v)
    }

    fn product(&mut self, depth: usize) -> Option<i64> {
        let mut v = self.value(depth)?;
        while let Some(op) = self.take(&['*', '/']) {
            let r = self.value(depth)?;
            v = if op == '*' {
                v.checked_mul(r)?
            } else {
                v.checked_div(r)?
            };
        }
        Some(v)
    }

    fn value(&mut self, depth: usize) -> Option<i64> {
        if depth > 32 {
            return None;
        }
        if self.take(&['-']).is_some() {
            return self.value(depth + 1)?.checked_neg();
        }
        if self.take(&['(']).is_some() {
            let v = self.sum(depth + 1)?;
            self.take(&[')'])?;
            return Some(v);
        }
        let end = self
            .rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(self.rest.len());
        let word = &self.rest[..end];
        self.rest = self.rest[end..].trim_start();
        if !word.starts_with(|c: char| c.is_ascii_digit()) {
            return (self.name)(word);
        }
        let digits = word.trim_end_matches(['u', 'U', 'l', 'L']);
        match digits
            .strip_prefix("0x")
            .or_else(|| digits.strip_prefix("0X"))
        {
            Some(hex) => i64::from_str_radix(hex, 16).ok(),
            None => digits.parse().ok(),
        }
    }
}

/// The named numbers of the source: `#define`s and enum values, as written.
#[derive(Debug, Clone, Default)]
pub struct Constants {
    /// The expression of each name. None when files disagree about it.
    exprs: BTreeMap<String, Option<String>>,
    /// The names declared together: an enum, or a block of `#define`s.
    groups: Vec<Vec<String>>,
}

/// Longer sets than this are no use as a list to choose from.
const MAX_GROUP: usize = 1000;

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// What the names of one block of `#define`s share when they belong together: `UI_DESC` for
/// `UI_DESC_HIDDEN`, `NODE` for `NODE_SHOP`, and nothing for `TRUE`.
fn family(name: &str) -> String {
    let words: Vec<&str> = name.split('_').collect();
    words[..(words.len() - 1).min(2)].join("_")
}

impl Constants {
    fn put(&mut self, name: &str, expr: Option<String>) {
        self.exprs
            .entry(name.to_string())
            .and_modify(|e| {
                if *e != expr {
                    *e = None;
                }
            })
            .or_insert(expr);
    }

    /// Adds another file's.
    pub fn add(&mut self, other: &Constants) {
        for (name, e) in &other.exprs {
            self.put(name, e.clone());
        }
        self.groups.extend(other.groups.iter().cloned());
    }

    /// `text` is as one release sees it (`cver::active`).
    pub fn scan(text: &str) -> Constants {
        let mut out = Constants::default();
        let raw: Vec<&str> = text.lines().collect();
        let code = strip_code(&raw);
        let mut block: Vec<(String, Vec<String>)> = Vec::new();
        for (line, raw) in code.iter().zip(&raw) {
            let Some(def) = line.trim_start().strip_prefix("#define") else {
                // a comment can stand between two that belong together
                if raw.trim().is_empty() || !line.trim().is_empty() {
                    out.groups.extend(block.drain(..).map(|(_, names)| names));
                }
                continue;
            };
            let def = def.trim();
            let end = def.find(|c| !is_word(c)).unwrap_or(def.len());
            let (name, value) = def.split_at(end);
            if name.is_empty() || !value.starts_with([' ', '\t']) {
                continue;
            }
            out.put(name, Some(value.trim().to_string()));
            let family = family(name);
            match block.iter_mut().find(|(f, _)| *f == family) {
                Some((_, names)) => names.push(name.to_string()),
                None => block.push((family, vec![name.to_string()])),
            }
        }
        out.groups.extend(block.into_iter().map(|(_, names)| names));

        let all = code.join("\n");
        for (at, _) in all.match_indices("enum") {
            let word = |c: Option<char>| c.is_some_and(is_word);
            if word(all[..at].chars().next_back()) || word(all[at + 4..].chars().next()) {
                continue;
            }
            let after = &all[at + 4..];
            let Some(open) = after.find(['{', ';', '(', ')', '=', ',']) else {
                continue;
            };
            if !after[open..].starts_with('{') {
                continue;
            }
            let Some(close) = after[open..].find('}') else {
                continue;
            };
            let body = &after[open + 1..open + close];
            if body.contains('#') {
                // the values depend on the version being built
                continue;
            }
            let mut before = "-1".to_string();
            let mut names = Vec::new();
            for item in body.split(',') {
                let (name, value) = match item.split_once('=') {
                    Some((n, v)) => (n.trim(), v.trim().to_string()),
                    None => (item.trim(), format!("({before}) + 1")),
                };
                if name.is_empty() || !name.chars().all(is_word) {
                    break;
                }
                out.put(name, Some(value));
                names.push(name.to_string());
                before = name.to_string();
            }
            out.groups.push(names);
        }
        out
    }

    /// Every constant that works out to a number.
    pub fn names(&self) -> Names {
        let mut values: HashMap<String, i64> = HashMap::new();
        // enum values refer to the one before, so work in passes until none is new
        loop {
            let found: Vec<(String, i64)> = self
                .exprs
                .iter()
                .filter(|(n, _)| !values.contains_key(*n))
                .filter_map(|(n, e)| {
                    let v = Expr::eval(e.as_deref()?, &|x| values.get(x).copied())?;
                    Some((n.clone(), v))
                })
                .collect();
            if found.is_empty() {
                break;
            }
            values.extend(found);
        }
        let mut out = Names {
            values,
            ..Names::default()
        };
        for g in &self.groups {
            let known = |n: &String| out.values.get(n).map(|v| (n.clone(), *v));
            let g: Vec<_> = g.iter().filter_map(known).collect();
            if g.is_empty() || g.len() > MAX_GROUP {
                continue;
            }
            for (n, _) in &g {
                out.group_of.entry(n.clone()).or_insert(out.groups.len());
            }
            out.groups.push(g);
        }
        out
    }
}

/// Names with their numbers, and the sets they come in.
#[derive(Debug, Clone, Default)]
pub struct Names {
    pub values: HashMap<String, i64>,
    pub groups: Vec<Vec<(String, i64)>>,
    group_of: HashMap<String, usize>,
}

impl Names {
    /// The number a name stands for. None for anything but one name.
    pub fn value(&self, text: &str) -> Option<i64> {
        self.values.get(text).copied()
    }

    /// The set in [`Names::groups`] that a name is in.
    pub fn group(&self, name: &str) -> Option<usize> {
        self.group_of.get(name).copied()
    }

    /// Tells one set of names from another.
    pub fn stamp(&self) -> u64 {
        let mut all: Vec<_> = self.values.iter().collect();
        all.sort();
        let mut h = DefaultHasher::new();
        all.hash(&mut h);
        h.finish()
    }
}

/// `CHAR_ID_BABY_MARIO` as `Baby mario`, in a set where most start with `CHAR_ID_`.
pub fn readable(name: &str, among: &[&str]) -> String {
    let mut skip = 0;
    if among.len() > 1 {
        for (at, _) in name.match_indices('_') {
            let same = among.iter().filter(|n| n.starts_with(&name[..=at]));
            if same.count() * 4 >= among.len() * 3 {
                skip = at + 1;
            }
        }
    }
    let text = name[skip..].replace('_', " ").to_lowercase();
    let mut chars = text.trim().chars();
    match chars.next() {
        Some(c) => c.to_uppercase().chain(chars).collect(),
        None => name.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_that_belong_together() {
        let mut c = Constants::scan(
            "enum Fruit { APPLE, PEAR = 5, PLUM, NUM_FRUIT };\n\
             #define UI_DESC_SHOWN 0\n\
             // hidden\n\
             #define UI_DESC_HIDDEN (UI_DESC_SHOWN + 2)\n\
             #define UI_NO_PARENT 0xFF\n\
             \n\
             #define UI_DESC_FAR 9\n\
             #define TWICE(a) ((a) * 2)\n\
             #define UNKNOWN sizeof(int)\n",
        );
        c.add(&Constants::scan(
            "#define TRUE 1\n#define FALSE 0\n#define UI_DESC_FAR 8\n",
        ));
        let n = c.names();
        let set = |name: &str| {
            let g = &n.groups[n.group(name)?];
            Some(
                g.iter()
                    .map(|(n, v)| format!("{n}={v}"))
                    .collect::<Vec<_>>()
                    .join(" "),
            )
        };
        let all = "APPLE=0 PEAR=5 PLUM=6 NUM_FRUIT=7";
        assert_eq!(set("PEAR").unwrap(), all);
        assert_eq!(
            set("UI_DESC_HIDDEN").unwrap(),
            "UI_DESC_SHOWN=0 UI_DESC_HIDDEN=2"
        );
        assert_eq!(set("UI_NO_PARENT").unwrap(), "UI_NO_PARENT=255");
        assert_eq!(set("TRUE").unwrap(), "TRUE=1 FALSE=0");
        // two files say something else, or it isn't a number
        for none in ["UI_DESC_FAR", "TWICE", "UNKNOWN"] {
            assert_eq!((n.value(none), n.group(none)), (None, None));
        }
    }

    #[test]
    fn names_read_like_words() {
        let ids = [
            "CHAR_ID_MARIO",
            "CHAR_ID_BABY_MARIO",
            "CHAR_ID_DK",
            "NUM_CHARS",
        ];
        assert_eq!(readable(ids[1], &ids), "Baby mario");
        assert_eq!(readable(ids[3], &ids), "Num chars");
        assert_eq!(readable("UI_NO_PARENT", &["UI_NO_PARENT"]), "Ui no parent");
        assert_eq!(readable("TRUE", &["TRUE", "FALSE"]), "True");
    }
}
